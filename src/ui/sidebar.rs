//! Settings content panes for installing, updating, launching, and uninstalling GitHub addons.

use std::borrow::Cow;

use eframe::egui::{self, RichText};

use crate::state::AppState;
use crate::state::navigation::AddonDetailItem;
use crate::ui::controls::{
    EmptyIcon, RowCtx, RowTone, action_row, empty_state_card, section_header,
};
use crate::ui::theme;

/// Renders `Settings -> Addons` (install button + installed addon list).
pub(crate) fn show_addons_root(ui: &mut egui::Ui, state: &AppState, ctx: RowCtx) -> Option<usize> {
    let mut clicked = None;

    section_header(ui, "GITHUB ADDONS");
    let install_subtitle: Cow<'_, str> = if let Some(progress) = state.addon_progress.as_deref() {
        Cow::Borrowed(progress)
    } else if state.addon_repo_url.is_empty() {
        Cow::Borrowed("Enter a GitHub owner/repo or repository URL")
    } else {
        Cow::Owned(format!("Last: {}", state.addon_repo_url))
    };

    if action_row(
        ui,
        ctx,
        0,
        "+ Install from GitHub",
        &install_subtitle,
        RowTone::Normal,
    ) {
        clicked = Some(0);
    }
    ui.add_space(theme::SECTION_GAP);

    section_header(ui, "INSTALLED");
    if state.installed_addons.is_empty() {
        empty_state_card(
            ui,
            EmptyIcon::Addon,
            "No Addons Installed",
            "Select '+ Install from GitHub' above to add community streaming apps or tools.",
            theme::ACCENT_FOCUS,
        );
    } else {
        for (idx, addon) in state.installed_addons.iter().enumerate() {
            let row_idx = idx + 1;
            let subtitle = if addon.manifest.description.is_empty() {
                format!("v{} • {}", addon.manifest.version, addon.manifest.id)
            } else {
                format!(
                    "v{} • {}",
                    addon.manifest.version, addon.manifest.description
                )
            };
            if action_row(
                ui,
                ctx,
                row_idx,
                &addon.manifest.name,
                &subtitle,
                RowTone::Normal,
            ) {
                clicked = Some(row_idx);
            }
            ui.add_space(theme::ROW_GAP);
        }
    }

    clicked
}

/// Renders `Settings -> Addons -> Addon Detail` (Launch, Update, Uninstall).
pub(crate) fn show_addon_detail(
    ui: &mut egui::Ui,
    state: &AppState,
    addon_index: usize,
    ctx: RowCtx,
) -> Option<usize> {
    let addon = state.installed_addons.get(addon_index)?;
    let mut clicked = None;

    if !addon.manifest.description.is_empty() {
        ui.label(
            RichText::new(&addon.manifest.description)
                .size(theme::FONT_BODY)
                .color(theme::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
    }
    ui.label(
        RichText::new(format!(
            "v{} • By {}",
            addon.manifest.version,
            if addon.manifest.author.is_empty() {
                "Community"
            } else {
                &addon.manifest.author
            },
        ))
        .size(theme::FONT_SMALL)
        .color(theme::ACCENT_MUTED),
    );
    ui.add_space(12.0);

    for (idx, item) in AddonDetailItem::ALL.iter().enumerate() {
        let (title, subtitle, tone): (&str, Cow<'_, str>, RowTone) = match item {
            AddonDetailItem::Launch => (
                "Launch Addon",
                Cow::Borrowed("Start this addon now"),
                RowTone::Normal,
            ),
            AddonDetailItem::Update => (
                "Update Addon",
                Cow::Borrowed(
                    state
                        .addon_progress
                        .as_deref()
                        .unwrap_or("Check for and install the latest version"),
                ),
                RowTone::Normal,
            ),
            AddonDetailItem::Uninstall => (
                "Uninstall Addon",
                Cow::Borrowed("Remove this addon from the console"),
                RowTone::Danger,
            ),
        };

        if action_row(ui, ctx, idx, title, &subtitle, tone) {
            clicked = Some(idx);
        }
        ui.add_space(theme::ROW_GAP);
    }

    clicked
}
