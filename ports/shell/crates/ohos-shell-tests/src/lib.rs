//! Host-runnable (`cargo test`) contract tests for `ports/shell/` pure logic:
//! - Document URI handle path mapping, suffix handling, and in-place Save / Save As / Cancel rules
//! - HarmonyOS PC AxisEvent (mouse wheel vs touchpad two-finger scroll vs touchpad pinch)
//! - Multi-touch touchscreen per-finger phase rules
//! - IME UTF-16 preedit offset conversion

#[path = "../../eframe-ohos-host/src/caption_guard.rs"]
pub mod caption_guard;
#[path = "../../eframe-ohos-host/src/doc_store.rs"]
pub mod doc_store;
#[path = "../../eframe-ohos-host/src/harbor_feed.rs"]
pub mod harbor_feed;
#[path = "../../eframe-ohos-host/src/image_util.rs"]
pub mod image_util;
#[path = "../../eframe-ohos-host/src/local_web.rs"]
pub mod local_web;

#[allow(dead_code)]
pub(crate) fn fetch_url_blocking(_url: &str, _timeout: std::time::Duration) -> Result<String, String> {
    Err("host test stub".to_owned())
}

#[allow(dead_code)]
pub(crate) fn request_url(_url: &str) {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisAction {
    None,
    Begin,
    Update,
    End,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisTool {
    Unknown,
    Mouse,
    TouchPad,
    Finger,
    Pen,
}

#[derive(Clone, Copy, Debug)]
pub struct AxisInput {
    pub vertical: f64,
    pub horizontal: f64,
    pub pinch: f64,
    pub action: AxisAction,
    pub tool: AxisTool,
    pub from_mouse_source: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AxisOutput {
    MouseWheelLines(f32, f32),
    TrackpadPan { dx: f32, dy: f32, phase: AxisAction },
    Pinch { delta: f64, phase: AxisAction },
}

/// Mirror of `winit`'s OHOS `AxisEvent` classifier so regressions can be caught on the host in ms.
#[derive(Default)]
pub struct AxisClassifier {
    pinch_scale: Option<f64>,
}

impl AxisClassifier {
    pub fn process(&mut self, axis: AxisInput) -> Option<AxisOutput> {
        let active_pinch = self.pinch_scale.is_some();
        let is_mouse_wheel = axis.tool == AxisTool::Mouse
            || (axis.tool == AxisTool::Unknown
                && axis.from_mouse_source
                && axis.pinch == 0.0
                && !active_pinch);

        let is_pinch = !is_mouse_wheel
            && (active_pinch
                || (axis.pinch > 0.0
                    && (axis.pinch != 1.0
                        || (axis.vertical == 0.0 && axis.horizontal == 0.0))));

        if is_pinch {
            return match axis.action {
                AxisAction::Begin => {
                    let scale = if axis.pinch > 0.0 { axis.pinch } else { 1.0 };
                    self.pinch_scale = Some(scale);
                    let delta = if scale != 1.0 { scale.ln() } else { 0.0 };
                    Some(AxisOutput::Pinch {
                        delta,
                        phase: AxisAction::Begin,
                    })
                }
                AxisAction::End | AxisAction::Cancel => self.pinch_scale.take().map(|prev| {
                    let delta = if prev > 0.0 && axis.pinch > 0.0 {
                        (axis.pinch / prev).ln()
                    } else {
                        0.0
                    };
                    AxisOutput::Pinch {
                        delta,
                        phase: axis.action,
                    }
                }),
                AxisAction::Update | AxisAction::None => {
                    if axis.pinch > 0.0 {
                        if let Some(prev) = self.pinch_scale {
                            self.pinch_scale = Some(axis.pinch);
                            let delta = (axis.pinch / prev).ln();
                            (delta != 0.0).then_some(AxisOutput::Pinch {
                                delta,
                                phase: AxisAction::Update,
                            })
                        } else if axis.pinch != 1.0 {
                            self.pinch_scale = Some(axis.pinch);
                            Some(AxisOutput::Pinch {
                                delta: axis.pinch.ln(),
                                phase: AxisAction::Begin,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                }
            };
        }

        if is_mouse_wheel {
            if matches!(axis.action, AxisAction::Update | AxisAction::None)
                && (axis.vertical != 0.0 || axis.horizontal != 0.0)
            {
                return Some(AxisOutput::MouseWheelLines(
                    -(axis.horizontal as f32) / 15.0,
                    -(axis.vertical as f32) / 15.0,
                ));
            }
            return None;
        }

        match axis.action {
            AxisAction::Begin => Some(AxisOutput::TrackpadPan {
                dx: -(axis.horizontal as f32),
                dy: -(axis.vertical as f32),
                phase: AxisAction::Begin,
            }),
            AxisAction::End | AxisAction::Cancel => Some(AxisOutput::TrackpadPan {
                dx: 0.0,
                dy: 0.0,
                phase: axis.action,
            }),
            AxisAction::Update | AxisAction::None => {
                (axis.vertical != 0.0 || axis.horizontal != 0.0).then_some(AxisOutput::TrackpadPan {
                    dx: -(axis.horizontal as f32),
                    dy: -(axis.vertical as f32),
                    phase: AxisAction::Update,
                })
            }
        }
    }
}

pub fn utf16_offset_to_byte(text: &str, utf16_idx: i32) -> usize {
    if utf16_idx <= 0 {
        return 0;
    }
    let target = utf16_idx as usize;
    let mut seen = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if seen >= target {
            return byte_idx;
        }
        seen += ch.len_utf16();
    }
    text.len()
}

/// Mirror of `winit`'s OHOS same-frame tap-release deferrer: ensures touchpad single-finger tap
/// and two-finger right-click tap (which fire Press+Release within <1 ms) deliver Release on the
/// next frame so `clicked()`/`secondary_clicked()` never collides with `pointer.any_pressed()`.
#[derive(Default)]
pub struct TapReleaseDeferrer {
    pressed_this_frame: Vec<u8>,
    deferred_releases: std::collections::VecDeque<u8>,
}

impl TapReleaseDeferrer {
    /// Returns events emitted immediately: `(button, pressed)`.
    pub fn on_mouse(&mut self, button: u8, pressed: bool) -> Vec<(u8, bool)> {
        let mut out = Vec::new();
        if pressed {
            let mut flushed = Vec::new();
            self.deferred_releases.retain(|&b| {
                if b == button {
                    flushed.push(b);
                    false
                } else {
                    true
                }
            });
            for b in flushed {
                out.push((b, false));
            }
            if !self.pressed_this_frame.contains(&button) {
                self.pressed_this_frame.push(button);
            }
            out.push((button, true));
        } else if self.pressed_this_frame.contains(&button) {
            self.deferred_releases.push_back(button);
        } else {
            out.push((button, false));
        }
        out
    }

    /// Runs before a frame's `RedrawRequested`: drains deferred releases only after the frame
    /// containing their `Press` has already rendered.
    pub fn before_redraw(&mut self) -> Vec<(u8, bool)> {
        if self.pressed_this_frame.is_empty() {
            self.deferred_releases
                .drain(..)
                .map(|b| (b, false))
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Runs right after a frame's `RedrawRequested`. Returns `true` if another frame is needed.
    pub fn after_redraw(&mut self) -> bool {
        self.pressed_this_frame.clear();
        !self.deferred_releases.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn touchpad_two_finger_scroll_with_mouse_source_emits_trackpad_pan_not_wheel_or_pinch() {
        let mut c = AxisClassifier::default();
        // On HarmonyOS PC, touchpad reports source_type == Mouse AND tool_type == TouchPad.
        let begin = c.process(AxisInput {
            vertical: 12.0,
            horizontal: -4.0,
            pinch: 0.0,
            action: AxisAction::Begin,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            begin,
            Some(AxisOutput::TrackpadPan {
                dx: 4.0,
                dy: -12.0,
                phase: AxisAction::Begin
            })
        );

        let update = c.process(AxisInput {
            vertical: 20.0,
            horizontal: 0.0,
            pinch: 0.0,
            action: AxisAction::Update,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            update,
            Some(AxisOutput::TrackpadPan {
                dx: 0.0,
                dy: -20.0,
                phase: AxisAction::Update
            })
        );

        // End must emit zero delta so the last frame is not double-scrolled.
        let end = c.process(AxisInput {
            vertical: 20.0,
            horizontal: 0.0,
            pinch: 0.0,
            action: AxisAction::End,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            end,
            Some(AxisOutput::TrackpadPan {
                dx: 0.0,
                dy: 0.0,
                phase: AxisAction::End
            })
        );
    }

    #[test]
    fn touchpad_pinch_never_emits_scroll_even_with_mouse_source_and_drift() {
        let mut c = AxisClassifier::default();
        let start = c.process(AxisInput {
            vertical: 0.0,
            horizontal: 0.0,
            pinch: 1.0,
            action: AxisAction::Begin,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            start,
            Some(AxisOutput::Pinch {
                delta: 0.0,
                phase: AxisAction::Begin
            })
        );

        // Even with slight vertical drift during pinch, only Pinch is emitted.
        let move1 = c.process(AxisInput {
            vertical: 3.0,
            horizontal: -1.0,
            pinch: 1.5,
            action: AxisAction::Update,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        match move1 {
            Some(AxisOutput::Pinch { delta, phase }) => {
                assert_eq!(phase, AxisAction::Update);
                assert!((delta - 1.5f64.ln()).abs() < 1e-9);
            }
            other => panic!("expected Pinch, got {other:?}"),
        }

        let end = c.process(AxisInput {
            vertical: 0.0,
            horizontal: 0.0,
            pinch: 1.5,
            action: AxisAction::End,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            end,
            Some(AxisOutput::Pinch {
                delta: 0.0,
                phase: AxisAction::End
            })
        );

        // Subsequent two-finger scroll works normally after pinch ends.
        let scroll = c.process(AxisInput {
            vertical: 15.0,
            horizontal: 0.0,
            pinch: 0.0,
            action: AxisAction::Update,
            tool: AxisTool::TouchPad,
            from_mouse_source: true,
        });
        assert_eq!(
            scroll,
            Some(AxisOutput::TrackpadPan {
                dx: 0.0,
                dy: -15.0,
                phase: AxisAction::Update
            })
        );
    }

    #[test]
    fn discrete_mouse_wheel_emits_lines_once_per_notch() {
        let mut c = AxisClassifier::default();
        assert_eq!(
            c.process(AxisInput {
                vertical: 15.0,
                horizontal: 0.0,
                pinch: 0.0,
                action: AxisAction::Begin,
                tool: AxisTool::Mouse,
                from_mouse_source: true,
            }),
            None
        );
        assert_eq!(
            c.process(AxisInput {
                vertical: 15.0,
                horizontal: 0.0,
                pinch: 0.0,
                action: AxisAction::Update,
                tool: AxisTool::Mouse,
                from_mouse_source: true,
            }),
            Some(AxisOutput::MouseWheelLines(0.0, -1.0))
        );
        assert_eq!(
            c.process(AxisInput {
                vertical: 15.0,
                horizontal: 0.0,
                pinch: 0.0,
                action: AxisAction::End,
                tool: AxisTool::Mouse,
                from_mouse_source: true,
            }),
            None
        );
    }

    #[test]
    fn utf16_offset_handles_ascii_cjk_and_surrogate_pairs() {
        let s = "A中😀B";
        // UTF-16 lengths: 'A'(1), '中'(1), '😀'(2), 'B'(1)
        assert_eq!(utf16_offset_to_byte(s, 0), 0);
        assert_eq!(utf16_offset_to_byte(s, 1), 1);
        assert_eq!(utf16_offset_to_byte(s, 2), 4);
        assert_eq!(utf16_offset_to_byte(s, 4), 8);
        assert_eq!(utf16_offset_to_byte(s, 5), 9);
        assert_eq!(utf16_offset_to_byte(s, 99), 9);
    }

    #[test]
    fn desktop_save_cache_supports_inplace_overwrite_without_repicking() {
        let cache = doc_store::DocCache::new();
        let path: PathBuf = doc_store::uri_path(9, "Report.docx");
        assert_eq!(doc_store::parse_uri_handle(&path), Some(9));
        cache.insert(path.clone(), b"v1".to_vec());
        assert_eq!(cache.read(&path).as_deref(), Some(b"v1".as_slice()));
        cache.insert(path.clone(), b"v2-saved-in-place".to_vec());
        assert_eq!(
            cache.read(&path).as_deref(),
            Some(b"v2-saved-in-place".as_slice())
        );
    }

    #[test]
    fn normalize_bgra_premul_with_row_stride_produces_straight_rgba() {
        // 2x1 BGRA8 premultiplied with 12-byte row stride (4 bytes padding).
        // Pixel 0: premul B=64, G=32, R=128, A=128 -> straight R=255, G=64, B=128, A=128
        // Pixel 1: A=0 -> R=0, G=0, B=0, A=0
        let src = [
            64u8, 32, 128, 128, 10, 20, 30, 0, 0xaa, 0xbb, 0xcc, 0xdd,
        ];
        let img = image_util::normalize_to_straight_rgba8(
            &src,
            2,
            1,
            12,
            image_util::PIXEL_FORMAT_BGRA_8888,
            image_util::ALPHA_TYPE_PREMULTIPLIED,
        )
        .expect("valid image");
        assert_eq!(img.width, 2);
        assert_eq!(img.height, 1);
        assert_eq!(img.rgba, vec![255, 64, 128, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn encode_rgba_png_emits_valid_png_chunks() {
        let rgba = [255u8, 0, 0, 255, 0, 255, 0, 128];
        let png = image_util::encode_rgba_png(2, 1, &rgba).expect("png bytes");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[12..16], b"IHDR");
        // IEND is the final 12 bytes: length=0, type="IEND", CRC=AE426082
        assert_eq!(
            &png[png.len() - 12..],
            &[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82]
        );
    }

    #[test]
    fn locale_to_posix_lang_maps_harmony_bcp47_tags() {
        assert_eq!(
            image_util::locale_to_posix_lang("zh-Hans-CN").as_deref(),
            Some("zh_CN.UTF-8")
        );
        assert_eq!(
            image_util::locale_to_posix_lang("zh-Hant").as_deref(),
            Some("zh_TW.UTF-8")
        );
        assert_eq!(
            image_util::locale_to_posix_lang("en-US").as_deref(),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            image_util::locale_to_posix_lang("ja").as_deref(),
            Some("ja_JP.UTF-8")
        );
        assert_eq!(image_util::locale_to_posix_lang(""), None);
    }

    #[test]
    fn touchpad_two_finger_tap_splits_same_frame_press_and_release_across_frames() {
        let mut d = TapReleaseDeferrer::default();
        const RIGHT: u8 = 2;
        // Touchpad two-finger tap fires Press + Release within <1ms before Frame 1 renders.
        assert_eq!(d.on_mouse(RIGHT, true), vec![(RIGHT, true)]);
        assert_eq!(d.on_mouse(RIGHT, false), vec![]);

        // Frame 1 renders Press only and schedules Frame 2.
        assert_eq!(d.before_redraw(), vec![]);
        assert!(d.after_redraw());

        // Frame 2 drains the deferred Release so `secondary_clicked()` runs with `any_pressed() == false`.
        assert_eq!(d.before_redraw(), vec![(RIGHT, false)]);
        assert!(!d.after_redraw());

        // Normal physical click across two frames emits Release immediately with zero deferral.
        assert_eq!(d.on_mouse(RIGHT, true), vec![(RIGHT, true)]);
        assert_eq!(d.before_redraw(), vec![]);
        assert!(!d.after_redraw());
        assert_eq!(d.on_mouse(RIGHT, false), vec![(RIGHT, false)]);
    }

    #[test]
    fn stage_file_bytes_sanitizes_name_and_isolates_slots() {
        let root = std::env::temp_dir().join(format!("ohos-shell-stage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p1 = doc_store::stage_file_bytes(&root, 7, "../../evil\\../demo.xlsx", b"abc")
            .expect("stage handle");
        assert!(p1.starts_with(root.join("7")));
        assert_eq!(p1.file_name().and_then(|n| n.to_str()), Some("demo.xlsx"));
        assert_eq!(std::fs::read(&p1).expect("read"), b"abc");

        let p2 = doc_store::stage_file_bytes(&root, 0, "..", b"xyz").expect("stage ephemeral");
        assert_eq!(p2.file_name().and_then(|n| n.to_str()), Some("opened-file"));
        let p3 = doc_store::stage_file_bytes(&root, 0, "..", b"123").expect("stage ephemeral 2");
        assert_ne!(p2, p3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn caption_guard_blocks_native_button_clicks_and_stray_releases() {
        let exclusion = caption_guard::CaptionRect::from_title_button_vp(
            0.0, 0.0, 1000.0, 700.0, 0.0, 0.0, 129.0, 47.0, 0.8,
        )
        .expect("valid exclusion rect");
        assert!(exclusion.contains(950.0, 20.0));
        assert!(!exclusion.contains(850.0, 20.0));

        let mut g = caption_guard::CaptionPointerGuard::default();
        assert_eq!(
            g.on_move(exclusion, 950.0, 20.0),
            caption_guard::PointerDecision::ReplaceWithPointerGone
        );
        assert_eq!(
            g.on_move(exclusion, 955.0, 22.0),
            caption_guard::PointerDecision::Drop
        );
        assert_eq!(
            g.on_button(exclusion, 955.0, 22.0, true),
            caption_guard::PointerDecision::Drop
        );
        // Releasing outside after pressing inside must also drop the unmatched release.
        assert_eq!(
            g.on_button(exclusion, 850.0, 20.0, false),
            caption_guard::PointerDecision::Drop
        );
        // Normal clicks outside keep working cleanly.
        assert_eq!(
            g.on_move(exclusion, 850.0, 20.0),
            caption_guard::PointerDecision::Keep
        );
        assert_eq!(
            g.on_button(exclusion, 850.0, 20.0, true),
            caption_guard::PointerDecision::Keep
        );
        assert_eq!(
            g.on_button(exclusion, 850.0, 20.0, false),
            caption_guard::PointerDecision::Keep
        );
    }
}
