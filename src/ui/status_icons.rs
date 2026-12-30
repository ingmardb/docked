//! Cached monochrome status icons (Bluetooth, Wi-Fi, Ethernet, Offline, Charging)
//! embedded from official open-source Microsoft Fluent UI and Lucide icon assets.

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};

const BT_ON_PNG: &[u8] = include_bytes!("../../assets/icons/bluetooth_on.png");
const BT_SCAN_PNG: &[u8] = include_bytes!("../../assets/icons/bluetooth_scanning.png");
const BT_OFF_PNG: &[u8] = include_bytes!("../../assets/icons/bluetooth_off.png");
const WIFI_PNG: &[u8] = include_bytes!("../../assets/icons/wifi.png");
const ETHERNET_PNG: &[u8] = include_bytes!("../../assets/icons/ethernet.png");
const OFFLINE_PNG: &[u8] = include_bytes!("../../assets/icons/offline.png");
const CHARGING_PNG: &[u8] = include_bytes!("../../assets/icons/charging.png");

/// Monochrome status icons rendered in the top status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusIconKind {
    BluetoothOn,
    BluetoothScanning,
    BluetoothOff,
    Wifi,
    Ethernet,
    Offline,
    Charging,
}

impl StatusIconKind {
    const COUNT: usize = 7;

    const fn index(self) -> usize {
        match self {
            Self::BluetoothOn => 0,
            Self::BluetoothScanning => 1,
            Self::BluetoothOff => 2,
            Self::Wifi => 3,
            Self::Ethernet => 4,
            Self::Offline => 5,
            Self::Charging => 6,
        }
    }

    const fn texture_name(self) -> &'static str {
        match self {
            Self::BluetoothOn => "status_icon_bt_on",
            Self::BluetoothScanning => "status_icon_bt_scanning",
            Self::BluetoothOff => "status_icon_bt_off",
            Self::Wifi => "status_icon_wifi",
            Self::Ethernet => "status_icon_ethernet",
            Self::Offline => "status_icon_offline",
            Self::Charging => "status_icon_charging",
        }
    }

    const fn png_bytes(self) -> &'static [u8] {
        match self {
            Self::BluetoothOn => BT_ON_PNG,
            Self::BluetoothScanning => BT_SCAN_PNG,
            Self::BluetoothOff => BT_OFF_PNG,
            Self::Wifi => WIFI_PNG,
            Self::Ethernet => ETHERNET_PNG,
            Self::Offline => OFFLINE_PNG,
            Self::Charging => CHARGING_PNG,
        }
    }
}

/// High-level network transport category derived from `SystemStatus::network_label`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkIconKind {
    Ethernet,
    Wifi,
    Offline,
}

/// Classifies a top-bar network status string into its corresponding icon type.
#[must_use]
pub(crate) fn classify_network_label(label: &str) -> NetworkIconKind {
    let trimmed = label.trim();
    if trimmed.eq_ignore_ascii_case("offline") {
        NetworkIconKind::Offline
    } else if trimmed.starts_with("Wi-Fi") || trimmed.eq_ignore_ascii_case("wifi") {
        NetworkIconKind::Wifi
    } else {
        NetworkIconKind::Ethernet
    }
}

/// Lazily decodes and caches all top-bar status icon textures once per `egui::Context`.
#[derive(Default)]
pub(crate) struct StatusIcons {
    handles: [Option<TextureHandle>; StatusIconKind::COUNT],
}

impl StatusIcons {
    /// Renders `kind` at `size`×`size` logical pixels tinted with `tint`.
    pub(crate) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        kind: StatusIconKind,
        size: f32,
        tint: Color32,
    ) -> egui::Response {
        let slot = &mut self.handles[kind.index()];
        let handle = slot.get_or_insert_with(|| {
            let color_image = decode_embedded_png(kind.png_bytes());
            ui.ctx()
                .load_texture(kind.texture_name(), color_image, TextureOptions::LINEAR)
        });
        ui.add(egui::Image::new((handle.id(), egui::vec2(size, size))).tint(tint))
    }
}

fn decode_embedded_png(bytes: &[u8]) -> ColorImage {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png).map_or_else(
        |_| ColorImage::filled([1, 1], Color32::TRANSPARENT),
        |img| {
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_status_icons_decode_to_64x64_with_alpha() {
        let kinds = [
            StatusIconKind::BluetoothOn,
            StatusIconKind::BluetoothScanning,
            StatusIconKind::BluetoothOff,
            StatusIconKind::Wifi,
            StatusIconKind::Ethernet,
            StatusIconKind::Offline,
            StatusIconKind::Charging,
        ];
        for kind in kinds {
            let img = decode_embedded_png(kind.png_bytes());
            assert_eq!(img.resolution(), [64, 64], "icon {kind:?} should be 64x64");
            let has_opaque = img.pixels().iter().any(|px| px.a() > 200);
            let has_transparent = img.pixels().iter().any(|px| px.a() == 0);
            assert!(has_opaque, "icon {kind:?} must have visible opaque pixels");
            assert!(
                has_transparent,
                "icon {kind:?} must have transparent background pixels"
            );
        }
    }

    #[test]
    fn classify_network_label_maps_ethernet_wifi_and_offline() {
        assert_eq!(classify_network_label("Offline"), NetworkIconKind::Offline);
        assert_eq!(classify_network_label("Wi-Fi"), NetworkIconKind::Wifi);
        assert_eq!(
            classify_network_label("Wi-Fi: LivingRoom"),
            NetworkIconKind::Wifi
        );
        assert_eq!(
            classify_network_label("Ethernet"),
            NetworkIconKind::Ethernet
        );
        assert_eq!(classify_network_label("Desktop"), NetworkIconKind::Ethernet);
    }
}
