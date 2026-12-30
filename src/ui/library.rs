//! Main console tile library, asynchronous bounded icon cache, and bottom controller hint bar.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, FontId, Margin, RichText, Sense,
    Stroke, StrokeKind, TextureHandle, TextureOptions,
};
use image::ImageReader;
use image::imageops::FilterType;
use tokio::sync::Semaphore;

use crate::config::{AutoPairDiscoveryMode, BindableAction, MAX_GRID_COLUMNS, MIN_GRID_COLUMNS};
use crate::input::ButtonGlyphs;
use crate::moonlight::service::StreamSuspension;
use crate::state::navigation::{FocusRegion, LibraryView};
use crate::state::{AppState, LibraryTile, TileAction, TileKind, TileStatus};
use crate::ui::controls::scroll_with_lead_in;
use crate::ui::{LibraryScrollKey, UiStringCache, glyphs, theme};

const MIN_TILE_WIDTH: f32 = 240.0;
const MAX_TILE_WIDTH: f32 = 380.0;
const TILE_ASPECT_HEIGHT_RATIO: f32 = 0.62;
const MIN_TILE_HEIGHT: f32 = 172.0;
const MAX_TILE_HEIGHT: f32 = 228.0;

/// Maximum decoded icon dimension uploaded to GPU VRAM (covers `52x52` up to 2x `HiDPI`).
pub const MAX_ICON_DIMENSION: u32 = 112;
const MAX_SOURCE_ICON_DIMENSION: u32 = 4096;
const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CONCURRENT_ICON_DECODES: usize = 2;

enum IconEntry {
    Loading,
    Ready(TextureHandle),
    Failed,
}

/// Asynchronous, resolution-capped `egui` texture cache for addon icons.
///
/// Icons are decoded and downscaled off the UI thread on Tokio's blocking pool, bounded to
/// [`MAX_ICON_DIMENSION`] pixels per side, and evicted automatically when addons are uninstalled
/// or updated.
pub struct IconCache {
    runtime: tokio::runtime::Handle,
    egui_ctx: egui::Context,
    suspension: Arc<StreamSuspension>,
    entries: HashMap<PathBuf, IconEntry>,
    tx: mpsc::Sender<(PathBuf, Option<ColorImage>)>,
    rx: mpsc::Receiver<(PathBuf, Option<ColorImage>)>,
    decode_permits: Arc<Semaphore>,
}

impl IconCache {
    /// Creates an empty [`IconCache`] backed by `runtime` for off-thread image decoding.
    #[must_use]
    pub fn new(
        runtime: tokio::runtime::Handle,
        egui_ctx: egui::Context,
        suspension: Arc<StreamSuspension>,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            runtime,
            egui_ctx,
            suspension,
            entries: HashMap::new(),
            tx,
            rx,
            decode_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_ICON_DECODES)),
        }
    }

    /// Uploads any icons decoded on background threads into `egui` textures.
    pub fn poll_decoded(&mut self) {
        for (path, decoded) in self.rx.try_iter() {
            // Drop results for icons that were evicted while decoding was in flight.
            let Some(slot) = self.entries.get_mut(&path) else {
                continue;
            };
            if let Some(color_image) = decoded {
                let handle = self.egui_ctx.load_texture(
                    path.to_string_lossy(),
                    color_image,
                    TextureOptions::LINEAR,
                );
                *slot = IconEntry::Ready(handle);
            } else {
                *slot = IconEntry::Failed;
            }
        }
    }

    /// Returns the cached texture handle for `path`, or schedules an asynchronous decode if not
    /// yet loaded.
    pub fn get_or_request(&mut self, path: &Path) -> Option<&TextureHandle> {
        if !self.entries.contains_key(path) {
            let owned_path = path.to_path_buf();
            self.entries.insert(owned_path.clone(), IconEntry::Loading);

            let tx = self.tx.clone();
            let ctx = self.egui_ctx.clone();
            let suspension = Arc::clone(&self.suspension);
            let permits = Arc::clone(&self.decode_permits);

            self.runtime.spawn(async move {
                let Ok(_permit) = permits.acquire_owned().await else {
                    return;
                };
                let path_for_decode = owned_path.clone();
                let decoded =
                    tokio::task::spawn_blocking(move || decode_and_resize_icon(&path_for_decode))
                        .await
                        .ok()
                        .flatten();

                if tx.send((owned_path, decoded)).is_ok() && !suspension.is_active() {
                    ctx.request_repaint();
                }
            });
            return None;
        }

        match self.entries.get(path) {
            Some(IconEntry::Ready(handle)) => Some(handle),
            _ => None,
        }
    }

    /// Evicts any cached textures whose paths are no longer in `active_paths`.
    pub fn retain_paths<'a>(&mut self, active_paths: impl IntoIterator<Item = &'a Path>) {
        let active: HashSet<&'a Path> = active_paths.into_iter().collect();
        self.entries
            .retain(|path, _| active.contains(path.as_path()));
    }

    /// Removes a specific icon path from the cache so it is re-decoded on next render.
    pub fn invalidate(&mut self, path: &Path) {
        self.entries.remove(path);
    }
}

/// Decodes an addon icon from `path` with strict memory/dimension limits and downscales it to fit
/// within [`MAX_ICON_DIMENSION`]×[`MAX_ICON_DIMENSION`] pixels.
#[must_use]
pub fn decode_and_resize_icon(path: &Path) -> Option<ColorImage> {
    let mut reader = ImageReader::open(path)
        .inspect_err(|err| tracing::warn!("Failed to open addon icon {}: {err}", path.display()))
        .ok()?
        .with_guessed_format()
        .inspect_err(|err| tracing::warn!("Failed to sniff addon icon {}: {err}", path.display()))
        .ok()?;

    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_ICON_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_ICON_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let img = reader
        .decode()
        .inspect_err(|err| tracing::warn!("Failed to decode addon icon {}: {err}", path.display()))
        .ok()?;

    let resized = if img.width() > MAX_ICON_DIMENSION || img.height() > MAX_ICON_DIMENSION {
        img.resize(MAX_ICON_DIMENSION, MAX_ICON_DIMENSION, FilterType::Triangle)
    } else {
        img
    };

    let rgba = resized.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Computes a responsive grid column count so tiles never overflow on narrow screens or stretch
/// excessively on ultrawide displays.
#[must_use]
pub(crate) fn responsive_grid_columns(available_width: f32, preferred: usize) -> usize {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped positive viewport width produces a small positive column bound"
    )]
    let max_fit = ((available_width + theme::GRID_SPACING) / (MIN_TILE_WIDTH + theme::GRID_SPACING))
        .floor()
        .max(1.0) as usize;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped positive viewport width produces a small positive column bound"
    )]
    let min_for_wide = ((available_width + theme::GRID_SPACING)
        / (MAX_TILE_WIDTH + theme::GRID_SPACING))
        .ceil()
        .max(1.0) as usize;

    preferred
        .min(max_fit)
        .max(min_for_wide.min(max_fit))
        .clamp(MIN_GRID_COLUMNS, MAX_GRID_COLUMNS)
}

/// Renders the main library grid and the bottom controller hint bar.
#[expect(
    clippy::too_many_lines,
    reason = "renders bottom bar, empty hero state, responsive grid, and scroll-on-change in one pass"
)]
pub(crate) fn show(
    ui: &mut egui::Ui,
    state: &mut AppState,
    icon_cache: &mut IconCache,
    ui_cache: &mut UiStringCache,
) {
    let active_glyphs = state.glyphs();
    let bt_status_hint = if state.status.connected_gamepads == 0 {
        if let Some(rem) = state.bluetooth_pairing_window_remaining(std::time::Instant::now()) {
            Some((
                crate::system::bluetooth::format_pairing_window_remaining(rem),
                theme::ACCENT_FOCUS,
            ))
        } else if state.system_ui.bluetooth_hunting
            && state.config.bluetooth.auto_pair_discovery_mode == AutoPairDiscoveryMode::Periodic
        {
            Some((
                "Auto-pair ready (periodic scan)".to_owned(),
                theme::TEXT_SECONDARY,
            ))
        } else {
            None
        }
    } else {
        None
    };
    let is_empty_hosts_hero = state.library_view == LibraryView::MoonlightHosts
        && state.config.hosts.is_empty()
        && state.discovered_hosts.is_empty();
    let focused_tile = match state.focus {
        FocusRegion::Library { index } => state.tiles.get(index),
        _ => None,
    };
    show_bottom_bar(
        ui,
        state.focus,
        &state.library_view,
        focused_tile,
        is_empty_hosts_hero,
        active_glyphs,
        bt_status_hint
            .as_ref()
            .map(|(text, color)| (text.as_str(), *color)),
    );

    let central_frame = egui::Frame::new()
        .fill(theme::BG_BASE)
        .inner_margin(Margin::symmetric(
            theme::SAFE_MARGIN_X,
            theme::SAFE_MARGIN_Y,
        ));

    let mut clicked_tile: Option<usize> = None;
    let mut back_clicked = false;
    let mut computed_cols = state.effective_grid_columns;
    let focused_index = match state.focus {
        FocusRegion::Library { index } => Some(index),
        FocusRegion::TopBar(_) | FocusRegion::Settings { .. } => None,
    };
    let next_scroll_key = focused_index.map(|index| LibraryScrollKey {
        view: state.library_view.clone(),
        index,
    });
    let should_scroll_focused =
        next_scroll_key.is_some() && ui_cache.last_scrolled_tile != next_scroll_key;
    ui_cache.last_scrolled_tile = next_scroll_key;

    let right_stick_scroll_delta = ui_cache.right_stick_scroll_delta;
    let confirm_pulse = ui_cache.confirm_pulse;
    let real_tile_count = state
        .tiles
        .iter()
        .filter(|tile| tile.kind != TileKind::Setup)
        .count();
    let (heading_title, back_label, count_text): (String, Option<&'static str>, String) =
        match &state.library_view {
            LibraryView::Home => (
                "Apps".to_owned(),
                None,
                ui_cache
                    .tile_count_label(real_tile_count, "app", "apps", "No apps yet")
                    .to_owned(),
            ),
            LibraryView::MoonlightHosts => (
                "Moonlight".to_owned(),
                Some("Apps"),
                ui_cache
                    .tile_count_label(state.config.hosts.len(), "PC", "PCs", "No PCs configured")
                    .to_owned(),
            ),
            LibraryView::MoonlightHostApps { host_id } => {
                let host_name = state
                    .config
                    .hosts
                    .iter()
                    .find(|h| h.id == *host_id)
                    .map_or("Streaming PC", |h| h.name.as_str())
                    .to_owned();
                let app_count = state.host_apps.get(host_id).map_or(0, Vec::len);
                let count_label = ui_cache
                    .tile_count_label(app_count, "app", "apps", "Select an action")
                    .to_owned();
                (host_name, Some("Moonlight"), count_label)
            }
        };

    let scroll_id_salt = match &state.library_view {
        LibraryView::Home => "library_scroll_home",
        LibraryView::MoonlightHosts => "library_scroll_hosts",
        LibraryView::MoonlightHostApps { .. } => "library_scroll_host_apps",
    };

    egui::CentralPanel::default()
        .frame(central_frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(parent_label) = back_label {
                    if draw_back_breadcrumb(ui, parent_label, active_glyphs) {
                        back_clicked = true;
                    }
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("›")
                            .strong()
                            .size(theme::FONT_HEADING)
                            .color(theme::ACCENT_MUTED),
                    );
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new(&heading_title)
                        .strong()
                        .size(theme::FONT_DISPLAY)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new(&count_text)
                        .size(theme::FONT_BODY)
                        .color(theme::TEXT_SECONDARY),
                );
            });
            ui.add_space(16.0);

            if is_empty_hosts_hero {
                computed_cols = 1;
                if draw_first_run_hero(
                    ui,
                    focused_index == Some(0),
                    state.host_discovery_active,
                    active_glyphs,
                ) {
                    clicked_tile = Some(0);
                }
                return;
            }

            let available_width = ui.available_width();
            let cols =
                responsive_grid_columns(available_width, state.config.effective_grid_columns());
            computed_cols = cols;

            #[expect(
                clippy::cast_precision_loss,
                reason = "grid column count is clamped to 1..=8"
            )]
            let cols_f32 = cols as f32;
            let tile_width =
                ((available_width - theme::GRID_SPACING * (cols_f32 - 1.0)) / cols_f32).max(200.0);
            let tile_height =
                (tile_width * TILE_ASPECT_HEIGHT_RATIO).clamp(MIN_TILE_HEIGHT, MAX_TILE_HEIGHT);
            let total_rows = state.tiles.len().div_ceil(cols);
            let row_stride = tile_height + theme::GRID_SPACING;

            egui::ScrollArea::vertical()
                .id_salt(scroll_id_salt)
                .auto_shrink([false, false])
                .show_rows(ui, row_stride, total_rows, |ui, row_range| {
                    if focused_index.is_some() && right_stick_scroll_delta.abs() > 0.01 {
                        ui.scroll_with_delta(egui::vec2(0.0, right_stick_scroll_delta));
                    }

                    // If the newly focused tile is outside the currently visible virtualized
                    // row window, scroll directly to its exact virtual Y position.
                    if should_scroll_focused && let Some(idx) = focused_index {
                        let target_row = idx / cols;
                        if !row_range.contains(&target_row) {
                            #[expect(
                                clippy::cast_precision_loss,
                                reason = "row index fits cleanly in f32 viewport coordinates"
                            )]
                            let rel_y = (target_row as f32 - row_range.start as f32) * row_stride;
                            let origin = ui.cursor().min;
                            let target_rect = egui::Rect::from_min_size(
                                egui::pos2(origin.x, origin.y + rel_y),
                                egui::vec2(available_width, tile_height),
                            );
                            scroll_with_lead_in(ui, target_rect, target_row == 0);
                        }
                    }

                    ui.spacing_mut().item_spacing.y = 0.0;
                    for row_idx in row_range {
                        let start = row_idx * cols;
                        let end = (start + cols).min(state.tiles.len());
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(4.0);
                            ui.spacing_mut().item_spacing.x = theme::GRID_SPACING;
                            for (col_idx, tile) in state.tiles[start..end].iter().enumerate() {
                                let tile_index = start + col_idx;
                                let is_focused = focused_index == Some(tile_index);
                                let response = draw_tile(
                                    ui,
                                    tile,
                                    egui::vec2(tile_width - 4.0, tile_height),
                                    is_focused,
                                    state.config.performance_mode,
                                    confirm_pulse,
                                    active_glyphs,
                                    icon_cache,
                                );
                                if is_focused && should_scroll_focused {
                                    scroll_with_lead_in(ui, response.rect, row_idx == 0);
                                }
                                if response.clicked() {
                                    clicked_tile = Some(tile_index);
                                }
                            }
                        });
                        ui.add_space((theme::GRID_SPACING - 4.0).max(0.0));
                    }
                });
        });

    state.effective_grid_columns = computed_cols;

    if back_clicked {
        state.library_back();
    } else if let Some(index) = clicked_tile {
        state.activate_tile(index);
    }
}

fn draw_back_breadcrumb(
    ui: &mut egui::Ui,
    parent_label: &str,
    active_glyphs: ButtonGlyphs<'_>,
) -> bool {
    let response = egui::Frame::new()
        .fill(theme::BG_CARD)
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(theme::RADIUS_MD))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                glyphs::action_badge(ui, active_glyphs, BindableAction::Back, 19.0);
                ui.label(
                    RichText::new(parent_label)
                        .strong()
                        .size(theme::FONT_BODY)
                        .color(theme::TEXT_SECONDARY),
                );
            });
        })
        .response;
    response.interact(Sense::click()).clicked()
}

fn draw_first_run_hero(
    ui: &mut egui::Ui,
    cta_focused: bool,
    discovering: bool,
    active_glyphs: ButtonGlyphs<'_>,
) -> bool {
    let mut activated = false;
    let avail = ui.available_size();
    let card_width = (avail.x - 48.0).clamp(380.0, 620.0);
    let top_pad = ((avail.y - 290.0) * 0.35).max(16.0);

    ui.vertical_centered(|ui| {
        ui.add_space(top_pad);
        egui::Frame::new()
            .fill(theme::BG_OVERLAY)
            .stroke(Stroke::new(1.5, theme::BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::symmetric(36, 30))
            .show(ui, |ui| {
                ui.set_width(card_width);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("No Streaming PCs Yet")
                            .strong()
                            .size(26.0)
                            .color(theme::TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            "Add a PC running Sunshine, Apollo, or GeForce Experience to browse and stream your games with Moonlight.",
                        )
                        .size(15.5)
                        .color(theme::TEXT_SECONDARY),
                    );
                    if discovering {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(
                                "Searching local network for nearby streaming PCs...",
                            )
                            .size(theme::FONT_SMALL)
                            .color(theme::ACCENT_FOCUS),
                        );
                    }
                    ui.add_space(24.0);

                    let (fill, fg, stroke) = if cta_focused {
                        (
                            theme::ACCENT_FOCUS,
                            theme::TEXT_ON_ACCENT,
                            Stroke::new(2.0, theme::TEXT_PRIMARY),
                        )
                    } else {
                        (
                            theme::BG_CARD,
                            theme::TEXT_PRIMARY,
                            Stroke::new(1.5, theme::ACCENT_FOCUS),
                        )
                    };

                    let cta_resp = crate::ui::controls::show_constant_frame(
                        ui,
                        fill,
                        stroke,
                        CornerRadius::same(10),
                        Margin::symmetric(24, 14),
                        |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                glyphs::action_badge(
                                    ui,
                                    active_glyphs,
                                    BindableAction::Confirm,
                                    24.0,
                                );
                                ui.label(
                                    RichText::new("Add Streaming PC")
                                        .strong()
                                        .size(18.0)
                                        .color(fg),
                                );
                            });
                        },
                    )
                    .response;
                    if cta_resp.interact(Sense::click()).clicked() {
                        activated = true;
                    }

                    ui.add_space(22.0);
                    glyphs::prompt_pair(
                        ui,
                        active_glyphs,
                        BindableAction::OpenSettings,
                        "System & Stream Settings",
                        14.5,
                        theme::TEXT_SECONDARY,
                    );
                });
            });
    });

    activated
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal tile draw helper passes immutable layout, focus, and pulse context without wrapper allocations"
)]
fn draw_tile(
    ui: &mut egui::Ui,
    tile: &LibraryTile,
    size: egui::Vec2,
    focused: bool,
    performance_mode: bool,
    confirm_pulse: f32,
    active_glyphs: ButtonGlyphs<'_>,
    icon_cache: &mut IconCache,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let [r, g, b] = tile.accent_rgb;
    let accent_color = Color32::from_rgb(r, g, b);
    paint_tile_card(
        ui,
        rect,
        tile,
        accent_color,
        focused,
        performance_mode,
        confirm_pulse,
    );

    // Tile content layout clipped cleanly inside the painted card.
    let content_rect = rect.shrink2(egui::vec2(14.0, 14.0));
    let footer_height = 26.0;
    let body_rect = egui::Rect::from_min_max(
        content_rect.min,
        egui::pos2(content_rect.max.x, content_rect.max.y - footer_height),
    );

    let mut body_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body_rect)
            .layout(egui::Layout::top_down(Align::LEFT)),
    );
    body_ui.set_clip_rect(body_rect);

    body_ui.add_space(2.0);
    body_ui.horizontal(|ui| {
        ui.label(
            RichText::new(tile.kind.badge())
                .strong()
                .size(13.0)
                .color(accent_color),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            let status_color = match tile.status {
                TileStatus::Running => theme::ACCENT_FOCUS,
                TileStatus::Online | TileStatus::Ready => theme::ACCENT_SUCCESS,
                TileStatus::Waking => theme::ACCENT_WARNING,
                TileStatus::Offline => theme::ACCENT_MUTED,
            };
            ui.label(
                RichText::new(tile.status.label())
                    .strong()
                    .size(13.0)
                    .color(status_color),
            );
        });
    });

    let cached_icon = tile
        .icon_path
        .as_deref()
        .and_then(|path| icon_cache.get_or_request(path));

    body_ui.add_space(12.0);
    body_ui.horizontal(|ui| {
        if let Some(texture) = cached_icon {
            ui.add(
                egui::Image::new((texture.id(), egui::vec2(52.0, 52.0)))
                    .corner_radius(CornerRadius::same(8)),
            );
        } else {
            draw_tile_monogram(ui, &tile.title, accent_color);
        }
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(&tile.title)
                        .strong()
                        .size(20.0)
                        .color(theme::TEXT_PRIMARY),
                )
                .truncate(),
            );
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(&tile.subtitle)
                        .size(14.0)
                        .color(theme::TEXT_SECONDARY),
                )
                .truncate(),
            );
        });
    });

    if focused {
        let footer_rect = egui::Rect::from_min_max(
            egui::pos2(content_rect.min.x, content_rect.max.y - footer_height),
            content_rect.max,
        );
        let mut footer_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(footer_rect)
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        footer_ui.set_clip_rect(footer_rect);
        draw_tile_action_prompt(&mut footer_ui, &tile.action, tile.status, active_glyphs);
    }

    response
}

fn draw_tile_monogram(ui: &mut egui::Ui, title: &str, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(52.0, 52.0), Sense::hover());
    let painter = ui.painter();
    let rounding = CornerRadius::same(10);
    let bg = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36);
    painter.rect_filled(rect, rounding, bg);
    painter.rect_stroke(rect, rounding, Stroke::new(1.5, accent), StrokeKind::Inside);

    let mut buf = [0_u8; 8];
    let initials = format_monogram(title, &mut buf);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initials,
        FontId::proportional(20.0),
        theme::TEXT_PRIMARY,
    );
}

fn format_monogram<'a>(title: &str, buf: &'a mut [u8; 8]) -> &'a str {
    let mut len = 0;
    let mut count = 0;
    for word in title.split_whitespace() {
        if let Some(ch) = word.chars().find(|c| c.is_alphanumeric()) {
            let upper = ch.to_ascii_uppercase();
            let mut tmp = [0_u8; 4];
            let encoded = upper.encode_utf8(&mut tmp).as_bytes();
            if len + encoded.len() <= buf.len() {
                buf[len..len + encoded.len()].copy_from_slice(encoded);
                len += encoded.len();
                count += 1;
                if count == 2 {
                    break;
                }
            }
        }
    }
    if len == 0 {
        "?"
    } else {
        std::str::from_utf8(&buf[..len]).unwrap_or("?")
    }
}

fn paint_tile_card(
    ui: &egui::Ui,
    rect: egui::Rect,
    tile: &LibraryTile,
    accent_color: Color32,
    focused: bool,
    performance_mode: bool,
    confirm_pulse: f32,
) {
    let painter = ui.painter();
    let focus_t = if performance_mode {
        if focused { 1.0 } else { 0.0 }
    } else {
        let raw = ui
            .ctx()
            .animate_bool(ui.make_persistent_id(&tile.id), focused);
        if focused {
            theme::ease_out_cubic(raw)
        } else {
            1.0 - theme::ease_out_cubic(1.0 - raw)
        }
    };

    let card_rect = rect;
    let bg = if focused {
        theme::BG_CARD_FOCUSED
    } else {
        theme::BG_CARD
    };
    let rounding = CornerRadius::same(theme::RADIUS_TILE);
    painter.rect_filled(card_rect, rounding, bg);

    // Performance Mode skips translucent washes and layered glow rings for crisp flat rendering.
    if !performance_mode {
        let wash_rect =
            egui::Rect::from_min_size(card_rect.min, egui::vec2(card_rect.width(), 38.0));
        painter.rect_filled(
            wash_rect,
            CornerRadius {
                nw: theme::RADIUS_TILE,
                ne: theme::RADIUS_TILE,
                sw: 0,
                se: 0,
            },
            Color32::from_rgba_unmultiplied(
                accent_color.r(),
                accent_color.g(),
                accent_color.b(),
                20,
            ),
        );
    }

    let stripe_rect = egui::Rect::from_min_size(card_rect.min, egui::vec2(card_rect.width(), 5.0));
    painter.rect_filled(
        stripe_rect,
        CornerRadius {
            nw: theme::RADIUS_TILE,
            ne: theme::RADIUS_TILE,
            sw: 0,
            se: 0,
        },
        accent_color,
    );

    if focused || focus_t > 0.01 {
        let ring_color = if focused && !performance_mode {
            theme::focus_ring_color(confirm_pulse)
        } else {
            theme::ACCENT_FOCUS
        };
        if !performance_mode {
            let halo_color = theme::with_alpha(ring_color, 0.22 * focus_t);
            painter.rect_stroke(
                card_rect.expand(2.0),
                CornerRadius::same(theme::RADIUS_MODAL),
                Stroke::new(2.5 * focus_t, halo_color),
                StrokeKind::Outside,
            );
        }
        painter.rect_stroke(
            card_rect,
            rounding,
            Stroke::new(
                if performance_mode {
                    theme::STROKE_FOCUS
                } else {
                    theme::STROKE_FOCUS_STRONG
                },
                ring_color,
            ),
            StrokeKind::Outside,
        );
    } else {
        painter.rect_stroke(
            card_rect,
            rounding,
            Stroke::new(theme::STROKE_THIN, theme::BORDER_SUBTLE),
            StrokeKind::Inside,
        );
    }
}

fn draw_tile_action_prompt(
    ui: &mut egui::Ui,
    action: &TileAction,
    status: TileStatus,
    active_glyphs: ButtonGlyphs<'_>,
) {
    let (primary, secondary) = match action {
        TileAction::OpenMoonlightHosts => ("Open", Some("Settings")),
        TileAction::OpenMoonlightHost { .. } => ("View Apps", Some("PC Settings")),
        TileAction::LaunchMoonlightApp { .. } => (
            if status == TileStatus::Running {
                "Resume"
            } else {
                "Stream"
            },
            Some("PC Settings"),
        ),
        TileAction::WakeHost { .. } => ("Wake", Some("PC Settings")),
        TileAction::RefreshHost { .. } => ("Refresh", Some("PC Settings")),
        TileAction::PairHost { .. } => ("Pair PC", Some("PC Settings")),
        TileAction::OpenHostSettings => ("Add PC", None),
        TileAction::AddAndPairDiscovered { .. } => ("Add & Pair", None),
        TileAction::OpenAddHost => ("Add Manually", None),
        TileAction::RefreshNearbyHosts => ("Refresh", None),
        TileAction::LaunchAddon { .. } => ("Launch", Some("Manage")),
    };

    ui.spacing_mut().item_spacing.x = 12.0;
    glyphs::prompt_pair(
        ui,
        active_glyphs,
        BindableAction::Confirm,
        primary,
        13.5,
        theme::ACCENT_FOCUS,
    );
    if let Some(sec) = secondary {
        glyphs::prompt_pair(
            ui,
            active_glyphs,
            BindableAction::ContextMenu,
            sec,
            13.5,
            theme::TEXT_SECONDARY,
        );
    }
}

fn library_tile_footer_hint(tile: Option<&LibraryTile>) -> (&'static str, Option<&'static str>) {
    match tile {
        Some(tile) => match tile.action {
            TileAction::OpenMoonlightHosts => ("Open", Some("Settings")),
            TileAction::OpenMoonlightHost { .. } => ("View Apps", Some("PC Settings")),
            TileAction::LaunchMoonlightApp { .. } => (
                if tile.status == TileStatus::Running {
                    "Resume"
                } else {
                    "Stream"
                },
                Some("PC Settings"),
            ),
            TileAction::WakeHost { .. } => ("Wake", Some("PC Settings")),
            TileAction::RefreshHost { .. } => ("Refresh", Some("PC Settings")),
            TileAction::PairHost { .. } => ("Pair PC", Some("PC Settings")),
            TileAction::LaunchAddon { .. } => ("Launch", Some("Manage")),
            TileAction::OpenHostSettings => ("Add PC", None),
            TileAction::AddAndPairDiscovered { .. } => ("Add & Pair", None),
            TileAction::OpenAddHost => ("Add Manually", None),
            TileAction::RefreshNearbyHosts => ("Refresh", None),
        },
        None => ("Select", None),
    }
}

fn show_bottom_bar(
    ui: &mut egui::Ui,
    focus: FocusRegion,
    library_view: &LibraryView,
    focused_tile: Option<&LibraryTile>,
    is_empty_hosts_hero: bool,
    active_glyphs: ButtonGlyphs<'_>,
    bt_status_hint: Option<(&str, Color32)>,
) {
    let bar_frame = egui::Frame::new()
        .fill(theme::BG_BAR)
        .inner_margin(Margin::symmetric(
            theme::BAR_MARGIN_X,
            theme::BOTTOM_BAR_MARGIN_Y,
        ))
        .stroke(Stroke::new(theme::STROKE_THIN, theme::BG_CARD));

    egui::Panel::bottom("bottom_hint_bar")
        .frame(bar_frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let nav_pill = if active_glyphs.is_keyboard() {
                        "Arrows"
                    } else {
                        "D-Pad"
                    };
                    glyphs::neutral_pill(ui, nav_pill, 19.0);
                    ui.label(
                        RichText::new("Navigate")
                            .size(theme::FONT_SMALL)
                            .color(theme::TEXT_SECONDARY),
                    );
                });

                let hint = |ui: &mut egui::Ui, action: BindableAction, label: &str| {
                    glyphs::prompt_pair(
                        ui,
                        active_glyphs,
                        action,
                        label,
                        theme::FONT_SMALL,
                        theme::TEXT_SECONDARY,
                    );
                };

                let in_sub_view = !matches!(library_view, LibraryView::Home);
                match focus {
                    FocusRegion::TopBar(_) => {
                        hint(ui, BindableAction::Confirm, "Open");
                        hint(ui, BindableAction::Back, "Back");
                    }
                    FocusRegion::Library { .. } if is_empty_hosts_hero => {
                        hint(ui, BindableAction::Confirm, "Add Streaming PC");
                        hint(ui, BindableAction::Back, "Back");
                        hint(ui, BindableAction::OpenSettings, "Settings");
                    }
                    _ => {
                        let (confirm_label, context_label) = library_tile_footer_hint(focused_tile);
                        hint(ui, BindableAction::Confirm, confirm_label);
                        if let Some(ctx_lbl) = context_label {
                            hint(ui, BindableAction::ContextMenu, ctx_lbl);
                        }
                        if in_sub_view {
                            hint(ui, BindableAction::Back, "Back");
                        }
                        hint(ui, BindableAction::OpenSettings, "Settings");
                    }
                }

                if let Some((hint_text, hint_color)) = bt_status_hint {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(hint_text)
                                    .size(theme::FONT_CAPTION)
                                    .color(hint_color),
                            )
                            .truncate(),
                        );
                    });
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn decode_and_resize_icon_caps_oversized_images() {
        let unique = format!(
            "docked-icon-test-{}.png",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(unique);
        let big = image::RgbaImage::from_pixel(256, 256, image::Rgba([20, 120, 220, 255]));
        big.save(&path).unwrap();

        let decoded = decode_and_resize_icon(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        assert_eq!(
            decoded.resolution(),
            [MAX_ICON_DIMENSION as usize, MAX_ICON_DIMENSION as usize]
        );
    }

    #[test]
    fn responsive_grid_columns_adapts_for_narrow_and_ultrawide() {
        assert_eq!(responsive_grid_columns(750.0, 4), 2);
        assert_eq!(responsive_grid_columns(1232.0, 4), 4);
        assert_eq!(responsive_grid_columns(1900.0, 4), 5);
    }

    #[test]
    fn format_monogram_extracts_up_to_two_initials() {
        let mut buf = [0_u8; 8];
        assert_eq!(format_monogram("Cyberpunk 2077", &mut buf), "C2");
        assert_eq!(format_monogram("Hades", &mut buf), "H");
        assert_eq!(format_monogram("   ", &mut buf), "?");
    }
}
