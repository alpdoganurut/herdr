use bytes::Bytes;
use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::protocol::{AttachScrollDirection, AttachScrollSource, ClientPaneInputEvent};

pub(super) fn downgrade_ineligible_pixel_mouse(
    events: &mut [ClientPaneInputEvent],
    pixel_mouse: bool,
    runtime_size: (u16, u16),
    runtime_pixels: Option<(u32, u32)>,
) {
    let (runtime_rows, runtime_cols) = runtime_size;
    for event in events {
        let ClientPaneInputEvent::Mouse {
            position, geometry, ..
        } = event
        else {
            continue;
        };
        let crate::protocol::ClientMousePosition::Pixels { x, y, column, row } = *position else {
            continue;
        };
        let exact = pixel_mouse
            && geometry.is_some_and(|geometry| {
                (runtime_rows, runtime_cols) == (geometry.rows, geometry.cols)
                    && runtime_pixels == Some((geometry.width_px, geometry.height_px))
                    && column < geometry.cols
                    && row < geometry.rows
                    && x > 0
                    && y > 0
                    && x <= geometry.width_px
                    && y <= geometry.height_px
            });
        if !exact {
            *position = crate::protocol::ClientMousePosition::Cell { column, row };
            *geometry = None;
        }
    }
}

pub(super) fn terminal_attach_mouse_position(
    runtime: &crate::terminal::TerminalRuntime,
    terminal_size: (u16, u16),
    cell_size: crate::kitty_graphics::HostCellSize,
    pixel_mouse: bool,
    host_sgr_pixels_active: bool,
    position: crate::protocol::ClientMousePosition,
    geometry: Option<crate::protocol::ClientMouseGeometry>,
) -> Option<crate::protocol::ClientMousePosition> {
    let runtime_size = runtime.current_size();
    let cell_fallback = |column, row| {
        (column < runtime_size.1 && row < runtime_size.0)
            .then_some(crate::protocol::ClientMousePosition::Cell { column, row })
    };
    let (x, y, column, row) = match position {
        crate::protocol::ClientMousePosition::Cell { column, row } => {
            return cell_fallback(column, row);
        }
        crate::protocol::ClientMousePosition::Pixels { x, y, column, row } => (x, y, column, row),
    };
    let Some(geometry) = geometry else {
        return cell_fallback(column, row);
    };
    let host_geometry = crate::input::mouse::HostGeometry::new(
        geometry.cols,
        geometry.rows,
        geometry.width_px,
        geometry.height_px,
    )?;
    if host_geometry.cell(x, y) != Some((column, row)) {
        return None;
    }
    let exact = (|| {
        let average_width = (geometry.width_px / u32::from(geometry.cols)).max(1);
        let average_height = (geometry.height_px / u32::from(geometry.rows)).max(1);
        let (child_width_px, child_height_px) = runtime.pixel_size()?;
        if !pixel_mouse
            || !host_sgr_pixels_active
            || !runtime.sgr_pixel_mouse_enabled()
            || terminal_size != (geometry.cols, geometry.rows)
            || runtime_size != (geometry.rows, geometry.cols)
            || !cell_size.is_known()
            || average_width != cell_size.width_px
            || average_height != cell_size.height_px
        {
            return None;
        }
        let crate::input::mouse::Position::Pixels { x, y } = (crate::input::mouse::HostPixels {
            x,
            y,
            geometry: host_geometry,
        })
        .pane_position(
            ratatui::layout::Rect::new(0, 0, geometry.cols, geometry.rows),
            child_width_px,
            child_height_px,
        )?
        else {
            return None;
        };
        Some(crate::protocol::ClientMousePosition::Pixels { x, y, column, row })
    })();
    exact.or_else(|| cell_fallback(column, row))
}

pub(super) fn apply_terminal_attach_scroll(
    runtime: &crate::terminal::TerminalRuntime,
    source: AttachScrollSource,
    direction: AttachScrollDirection,
    lines: u16,
    column: Option<u16>,
    row: Option<u16>,
    modifiers: u8,
) -> Result<(), String> {
    apply_scroll(
        runtime,
        source,
        direction,
        lines,
        crate::input::mouse::Position::Cell {
            column: column.unwrap_or(0),
            row: row.unwrap_or(0),
        },
        modifiers,
    )
}

fn apply_scroll(
    runtime: &crate::terminal::TerminalRuntime,
    source: AttachScrollSource,
    direction: AttachScrollDirection,
    lines: u16,
    position: crate::input::mouse::Position,
    modifiers: u8,
) -> Result<(), String> {
    let wheel_kind = match direction {
        AttachScrollDirection::Up => MouseEventKind::ScrollUp,
        AttachScrollDirection::Down => MouseEventKind::ScrollDown,
    };
    if let AttachScrollSource::PageKey { input } = source {
        let host_scroll = runtime
            .plain_page_keys_use_host_scrollback()
            .unwrap_or(false);
        if host_scroll {
            match direction {
                AttachScrollDirection::Up => runtime.scroll_up(lines.max(1) as usize),
                AttachScrollDirection::Down => runtime.scroll_down(lines.max(1) as usize),
            }
            return Ok(());
        }
        return send_terminal_attach_input(runtime, input);
    }

    match runtime.wheel_routing() {
        Some(crate::pane::WheelRouting::MouseReport) => {
            runtime.scroll_reset();
            let Some(bytes) = runtime.encode_mouse_wheel(
                wheel_kind,
                position,
                KeyModifiers::from_bits_truncate(modifiers),
            ) else {
                return Err(format!(
                    "failed to encode terminal attach mouse wheel event: {wheel_kind:?}"
                ));
            };
            runtime
                .try_send_bytes(Bytes::from(bytes))
                .map_err(|err| format!("terminal attach mouse wheel input failed: {err}"))?;
        }
        Some(crate::pane::WheelRouting::AlternateScroll) => {
            runtime.scroll_reset();
            let Some(bytes) = runtime.encode_alternate_scroll(wheel_kind) else {
                return Ok(());
            };
            runtime
                .try_send_bytes(Bytes::from(bytes))
                .map_err(|err| format!("terminal attach alternate scroll input failed: {err}"))?;
        }
        Some(crate::pane::WheelRouting::HostScroll) | None => match direction {
            AttachScrollDirection::Up => runtime.scroll_up(lines.max(1) as usize),
            AttachScrollDirection::Down => runtime.scroll_down(lines.max(1) as usize),
        },
    }
    Ok(())
}

/// Fork (agents v2): where a batch of client-shell input events came from,
/// for the turn origin; `None` when it is not input (mouse only, key
/// releases). A submit is an Enter press or text with a line break; a paste
/// alone is not.
pub(super) fn client_input_source(
    events: &[ClientPaneInputEvent],
) -> Option<crate::agents_model::InputSource> {
    let mut input = false;
    let mut submit = false;
    for event in events {
        match event {
            ClientPaneInputEvent::Mouse { .. } => {}
            ClientPaneInputEvent::Key { code, kind, .. } => {
                if matches!(kind, crate::protocol::ClientKeyKind::Release) {
                    continue;
                }
                input = true;
                submit |= code.to_crossterm() == KeyCode::Enter;
            }
            ClientPaneInputEvent::TextCommit(text) => {
                input = true;
                submit |= text.contains(['\n', '\r']);
            }
            ClientPaneInputEvent::Paste(_) => input = true,
        }
    }
    input.then_some(crate::agents_model::InputSource::Client {
        submit,
        attach: false,
    })
}

/// Fork (agents v2): terminal-attach bytes as input for the turn origin. A
/// CR or LF submits. Mouse reports (SGR `ESC [ < … M|m`, X10 `ESC [ M` and
/// three bytes) are not typing, wherever they sit in the batch; a batch of
/// mouse reports only is `Internal`. One scan, no allocation.
pub(super) fn attach_input_source(data: &[u8]) -> crate::agents_model::InputSource {
    let mut input = false;
    let mut submit = false;
    let mut index = 0;
    while index < data.len() {
        let rest = &data[index..];
        if rest.starts_with(b"\x1b[<") {
            // Up to and including the final M or m.
            index += rest
                .iter()
                .position(|byte| matches!(byte, b'M' | b'm'))
                .map_or(rest.len(), |end| end + 1);
            continue;
        }
        if rest.starts_with(b"\x1b[M") {
            index += 6.min(rest.len());
            continue;
        }
        input = true;
        submit |= matches!(rest[0], b'\r' | b'\n');
        index += 1;
    }
    if !input {
        return crate::agents_model::InputSource::Internal;
    }
    crate::agents_model::InputSource::Client {
        submit,
        attach: true,
    }
}

/// Fork (seen on reply): whether a batch of client-shell input events
/// submits a reply to the pane (src/app/tab_seen.rs): an Enter key press (or
/// its auto-repeat) without modifiers, or committed text carrying a CR.
/// Stricter than `client_input_source`'s `submit`, which also counts a
/// modified Enter and LF: Shift+Enter, Alt+Enter and Ctrl+J insert a newline
/// in agent prompts and do not submit. Typing, pastes (even with line breaks)
/// and mouse events never reply. A key herdr binds (e.g. `cmd+enter` bound to
/// `toggle_tab_seen`) is consumed by the client and never arrives here.
pub(super) fn client_input_replies(events: &[ClientPaneInputEvent]) -> bool {
    events.iter().any(|event| match event {
        ClientPaneInputEvent::Key {
            code,
            modifiers,
            kind,
            ..
        } => {
            !matches!(kind, crate::protocol::ClientKeyKind::Release)
                && code.to_crossterm() == KeyCode::Enter
                && KeyModifiers::from_bits_truncate(*modifiers).is_empty()
        }
        ClientPaneInputEvent::TextCommit(text) => text.contains('\r'),
        ClientPaneInputEvent::Mouse { .. } | ClientPaneInputEvent::Paste(_) => false,
    })
}

/// Fork (seen on reply): [`client_input_replies`] for terminal-attach bytes: a
/// CR outside a bracketed paste (`ESC [200~` … `ESC [201~`) and not right
/// after an ESC (Alt+Enter in the legacy encoding). Mouse reports carry no CR.
/// A legacy terminal that sends Shift+Enter as a bare CR cannot be told apart
/// and counts as a reply. One scan, no allocation.
pub(super) fn attach_input_replies(data: &[u8]) -> bool {
    const PASTE_START: &[u8] = b"\x1b[200~";
    const PASTE_END: &[u8] = b"\x1b[201~";
    let mut index = 0;
    let mut in_paste = false;
    while index < data.len() {
        let rest = &data[index..];
        if rest.starts_with(PASTE_START) {
            in_paste = true;
            index += PASTE_START.len();
            continue;
        }
        if rest.starts_with(PASTE_END) {
            in_paste = false;
            index += PASTE_END.len();
            continue;
        }
        if !in_paste && rest[0] == b'\r' && (index == 0 || data[index - 1] != 0x1b) {
            return true;
        }
        index += 1;
    }
    false
}

pub(super) fn apply_terminal_attach_input(
    runtime: &crate::terminal::TerminalRuntime,
    data: Vec<u8>,
) -> Result<(), String> {
    if !data.is_empty() {
        runtime.note_user_input(std::time::Instant::now());
    }
    send_terminal_attach_input(runtime, data)
}

/// The attach input without the user-input stamp (page keys only scroll).
fn send_terminal_attach_input(
    runtime: &crate::terminal::TerminalRuntime,
    data: Vec<u8>,
) -> Result<(), String> {
    runtime.scroll_reset();
    if let Some(text) = crate::raw_input::complete_text_bracketed_paste(&data) {
        runtime
            .try_send_paste(text.to_owned())
            .map_err(|err| format!("terminal attach paste failed: {err}"))
    } else {
        runtime
            .try_send_bytes(Bytes::from(data))
            .map_err(|err| format!("terminal attach input failed: {err}"))
    }
}

#[cfg(test)]
pub(crate) fn test_apply_client_pane_input_events(
    runtime: &crate::terminal::TerminalRuntime,
    events: &[ClientPaneInputEvent],
) -> Result<bool, String> {
    apply_client_pane_input_events(runtime, events)
}

pub(super) fn apply_client_pane_input_events(
    runtime: &crate::terminal::TerminalRuntime,
    events: &[ClientPaneInputEvent],
) -> Result<bool, String> {
    let mut keyboard_forwarded = false;
    apply_client_terminal_input_events(runtime, events, true, &mut keyboard_forwarded)?;
    Ok(keyboard_forwarded)
}

pub(super) fn apply_client_popup_input_events(
    runtime: &crate::terminal::TerminalRuntime,
    events: &[ClientPaneInputEvent],
) -> Result<bool, String> {
    let mut keyboard_forwarded = false;
    apply_client_terminal_input_events(runtime, events, false, &mut keyboard_forwarded)?;
    Ok(keyboard_forwarded)
}

pub(super) fn apply_client_terminal_input_events(
    runtime: &crate::terminal::TerminalRuntime,
    events: &[ClientPaneInputEvent],
    host_page_keys: bool,
    keyboard_forwarded: &mut bool,
) -> Result<(), String> {
    for event in events {
        if let ClientPaneInputEvent::Mouse {
            kind,
            position,
            modifiers,
            lines,
            ..
        } = event
        {
            let kind = kind.to_crossterm();
            let modifiers = KeyModifiers::from_bits_truncate(*modifiers);
            let position = match position {
                crate::protocol::ClientMousePosition::Cell { column, row } => {
                    crate::input::mouse::Position::Cell {
                        column: *column,
                        row: *row,
                    }
                }
                crate::protocol::ClientMousePosition::Pixels { x, y, column, row } => {
                    if runtime.sgr_pixel_mouse_enabled() {
                        crate::input::mouse::Position::Pixels { x: *x, y: *y }
                    } else {
                        crate::input::mouse::Position::Cell {
                            column: *column,
                            row: *row,
                        }
                    }
                }
            };
            let bytes = match kind {
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    let direction = if kind == MouseEventKind::ScrollUp {
                        AttachScrollDirection::Up
                    } else {
                        AttachScrollDirection::Down
                    };
                    apply_scroll(
                        runtime,
                        AttachScrollSource::Wheel,
                        direction,
                        (*lines).max(1),
                        position,
                        modifiers.bits(),
                    )?;
                    continue;
                }
                MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight => runtime
                    .encode_mouse_wheel(kind, position, modifiers)
                    .unwrap_or_default(),
                MouseEventKind::Down(_) | MouseEventKind::Up(_) | MouseEventKind::Drag(_) => {
                    runtime
                        .encode_mouse_button(kind, position, modifiers)
                        .unwrap_or_default()
                }
                MouseEventKind::Moved => runtime
                    .encode_mouse_motion(kind, position, modifiers)
                    .unwrap_or_default(),
            };
            if !bytes.is_empty() {
                if kind != MouseEventKind::Moved {
                    runtime.scroll_reset();
                }
                runtime
                    .try_send_bytes(Bytes::from(bytes))
                    .map_err(|err| format!("targeted pane mouse input failed: {err}"))?;
            }
            continue;
        }

        match event.to_raw_input_event() {
            crate::raw_input::RawInputEvent::Key(key) => {
                let key_event = key.as_key_event();
                if host_page_keys
                    && matches!(key_event.code, KeyCode::PageUp | KeyCode::PageDown)
                    && key_event.modifiers.is_empty()
                    && runtime.plain_page_keys_use_host_scrollback() == Some(true)
                {
                    match key_event.kind {
                        KeyEventKind::Release => continue,
                        KeyEventKind::Press | KeyEventKind::Repeat => {
                            let lines = runtime.current_size().0.max(1) as usize;
                            if key_event.code == KeyCode::PageUp {
                                runtime.scroll_up(lines);
                            } else {
                                runtime.scroll_down(lines);
                            }
                            continue;
                        }
                    }
                }

                runtime.scroll_reset();
                if key_event.kind != KeyEventKind::Release {
                    runtime.note_user_input(std::time::Instant::now());
                }
                let bytes = runtime.encode_terminal_key(key);
                if !bytes.is_empty() {
                    runtime
                        .try_send_bytes(Bytes::from(bytes))
                        .map_err(|err| format!("targeted pane key input failed: {err}"))?;
                    *keyboard_forwarded |= key_event.kind != KeyEventKind::Release;
                }
            }
            crate::raw_input::RawInputEvent::Text(text) => {
                runtime.scroll_reset();
                runtime.note_user_input(std::time::Instant::now());
                runtime
                    .try_send_bytes(Bytes::copy_from_slice(text.as_str().as_bytes()))
                    .map_err(|err| format!("targeted pane text input failed: {err}"))?;
                *keyboard_forwarded |= !text.as_str().is_empty();
            }
            crate::raw_input::RawInputEvent::Paste(text) => {
                runtime.scroll_reset();
                runtime.note_user_input(std::time::Instant::now());
                runtime
                    .try_send_paste(text)
                    .map_err(|err| format!("targeted pane paste failed: {err}"))?;
            }
            crate::raw_input::RawInputEvent::Mouse(_)
            | crate::raw_input::RawInputEvent::OuterFocusGained
            | crate::raw_input::RawInputEvent::OuterFocusLost
            | crate::raw_input::RawInputEvent::HostDefaultColor { .. }
            | crate::raw_input::RawInputEvent::HostPaletteColors { .. }
            | crate::raw_input::RawInputEvent::HostColorSchemeChanged(_)
            | crate::raw_input::RawInputEvent::HostCellSizeReport { .. }
            | crate::raw_input::RawInputEvent::Unsupported => {
                return Err("non-pane input reached targeted pane input".to_owned());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn client_input_classifies_submits_and_skips_mouse_and_releases() {
        use crate::agents_model::InputSource;
        use crate::protocol::{ClientKeyCode, ClientKeyKind};
        let key = |code, kind| ClientPaneInputEvent::Key {
            code,
            modifiers: 0,
            kind,
            repeat_count: 1,
            shifted_codepoint: None,
            generated_text: None,
            tracks_release: false,
            physical_key_id: None,
            windows_record: None,
        };
        let client = |submit| {
            Some(InputSource::Client {
                submit,
                attach: false,
            })
        };
        assert_eq!(
            super::client_input_source(&[key(ClientKeyCode::Esc, ClientKeyKind::Press)]),
            client(false)
        );
        assert_eq!(
            super::client_input_source(&[
                ClientPaneInputEvent::Paste("a\nb".into()),
                key(ClientKeyCode::Enter, ClientKeyKind::Press)
            ]),
            client(true)
        );
        assert_eq!(
            super::client_input_source(&[ClientPaneInputEvent::Paste("a\nb".into())]),
            client(false)
        );
        assert_eq!(
            super::client_input_source(&[ClientPaneInputEvent::TextCommit("y\r".into())]),
            client(true)
        );
        assert_eq!(
            super::client_input_source(&[key(ClientKeyCode::Enter, ClientKeyKind::Release)]),
            None
        );
        assert_eq!(super::client_input_source(&[]), None);
        assert_eq!(
            super::attach_input_source(b"ls\r"),
            InputSource::Client {
                submit: true,
                attach: true
            }
        );
        // Mouse reports alone are not input, in any number.
        assert_eq!(
            super::attach_input_source(b"\x1b[<65;10;5M\x1b[<0;3;4m\x1b[M !!"),
            InputSource::Internal
        );
        // A mouse report coalesced with typing: the typing still counts.
        assert_eq!(
            super::attach_input_source(b"\x1b[<65;10;5Mls\r"),
            InputSource::Client {
                submit: true,
                attach: true
            }
        );
        assert_eq!(
            super::attach_input_source(b"x\x1b[M !!"),
            InputSource::Client {
                submit: false,
                attach: true
            }
        );
    }

    use super::*;

    #[tokio::test]
    async fn terminal_attach_stale_geometry_falls_back_to_the_canonical_cell() {
        let runtime = crate::terminal::TerminalRuntime::test_with_screen_bytes(20, 5, b"");
        let position = crate::protocol::ClientMousePosition::Pixels {
            x: 121,
            y: 81,
            column: 12,
            row: 4,
        };

        assert_eq!(
            terminal_attach_mouse_position(
                &runtime,
                (20, 5),
                crate::kitty_graphics::HostCellSize {
                    width_px: 10,
                    height_px: 20,
                },
                true,
                false,
                position,
                Some(crate::protocol::ClientMouseGeometry {
                    cols: 20,
                    rows: 5,
                    width_px: 200,
                    height_px: 100,
                }),
            ),
            Some(crate::protocol::ClientMousePosition::Cell { column: 12, row: 4 })
        );
        assert_eq!(
            terminal_attach_mouse_position(
                &runtime,
                (20, 5),
                crate::kitty_graphics::HostCellSize {
                    width_px: 10,
                    height_px: 20,
                },
                true,
                false,
                crate::protocol::ClientMousePosition::Pixels {
                    x: 120,
                    y: 80,
                    column: 12,
                    row: 4,
                },
                Some(crate::protocol::ClientMouseGeometry {
                    cols: 20,
                    rows: 5,
                    width_px: 200,
                    height_px: 100,
                }),
            ),
            None
        );
        assert_eq!(
            terminal_attach_mouse_position(
                &runtime,
                (80, 24),
                crate::kitty_graphics::HostCellSize::default(),
                false,
                false,
                crate::protocol::ClientMousePosition::Cell { column: 12, row: 4 },
                None,
            ),
            Some(crate::protocol::ClientMousePosition::Cell { column: 12, row: 4 })
        );
    }

    #[test]
    fn only_an_unmodified_enter_replies() {
        use crate::protocol::{ClientKeyCode, ClientKeyKind};
        let key = |code, modifiers, kind| ClientPaneInputEvent::Key {
            code,
            modifiers,
            kind,
            repeat_count: 1,
            shifted_codepoint: None,
            generated_text: None,
            tracks_release: false,
            physical_key_id: None,
            windows_record: None,
        };
        let enter = |modifiers, kind| key(ClientKeyCode::Enter, modifiers, kind);
        assert!(super::client_input_replies(&[enter(
            0,
            ClientKeyKind::Press
        )]));
        assert!(super::client_input_replies(&[enter(
            0,
            ClientKeyKind::Repeat
        )]));
        assert!(!super::client_input_replies(&[enter(
            0,
            ClientKeyKind::Release
        )]));
        for modifiers in [
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
            KeyModifiers::SUPER,
        ] {
            assert!(
                !super::client_input_replies(&[enter(modifiers.bits(), ClientKeyKind::Press)]),
                "{modifiers:?}+Enter is a newline, not a reply"
            );
        }
        // Typing alone, a paste with line breaks, mouse: never a reply.
        assert!(!super::client_input_replies(&[key(
            ClientKeyCode::Char('y'),
            0,
            ClientKeyKind::Press
        )]));
        assert!(!super::client_input_replies(&[
            ClientPaneInputEvent::Paste("a\r\nb\r".into())
        ]));
        assert!(!super::client_input_replies(&[
            ClientPaneInputEvent::TextCommit("a\nb".into())
        ]));
        assert!(super::client_input_replies(&[
            ClientPaneInputEvent::TextCommit("y\r".into())
        ]));
        assert!(super::client_input_replies(&[
            ClientPaneInputEvent::Paste("text".into()),
            enter(0, ClientKeyKind::Press),
        ]));
        assert!(!super::client_input_replies(&[]));
    }

    #[test]
    fn attach_replies_on_a_cr_outside_pastes() {
        assert!(super::attach_input_replies(b"ls\r"));
        assert!(super::attach_input_replies(b"\r"));
        assert!(!super::attach_input_replies(b"ls"));
        assert!(
            !super::attach_input_replies(b"a\nb"),
            "LF (Ctrl+J) is a newline"
        );
        assert!(!super::attach_input_replies(b"\x1b\r"), "Alt+Enter");
        assert!(!super::attach_input_replies(b"\x1b[200~a\rb\r\x1b[201~"));
        assert!(super::attach_input_replies(b"\x1b[200~a\rb\x1b[201~\r"));
        assert!(!super::attach_input_replies(b"\x1b[<0;3;4M\x1b[<0;3;4m"));
    }

    #[test]
    fn ineligible_shell_pixel_mouse_uses_its_canonical_cell_position() {
        let mut events = vec![ClientPaneInputEvent::Mouse {
            kind: crate::protocol::ClientMouseKind::Down(crate::protocol::ClientMouseButton::Left),
            position: crate::protocol::ClientMousePosition::Pixels {
                x: 121,
                y: 81,
                column: 12,
                row: 4,
            },
            geometry: Some(crate::protocol::ClientMouseGeometry {
                cols: 20,
                rows: 5,
                width_px: 200,
                height_px: 100,
            }),
            modifiers: 0,
            lines: 1,
        }];

        downgrade_ineligible_pixel_mouse(&mut events, false, (5, 20), Some((200, 100)));

        assert!(matches!(
            events.as_slice(),
            [ClientPaneInputEvent::Mouse {
                position: crate::protocol::ClientMousePosition::Cell { column: 12, row: 4 },
                ..
            }]
        ));
    }

    #[test]
    fn eligible_shell_pixel_mouse_remains_exact() {
        let position = crate::protocol::ClientMousePosition::Pixels {
            x: 121,
            y: 81,
            column: 12,
            row: 4,
        };
        let mut events = vec![ClientPaneInputEvent::Mouse {
            kind: crate::protocol::ClientMouseKind::Moved,
            position,
            geometry: Some(crate::protocol::ClientMouseGeometry {
                cols: 20,
                rows: 5,
                width_px: 200,
                height_px: 100,
            }),
            modifiers: 0,
            lines: 1,
        }];

        downgrade_ineligible_pixel_mouse(&mut events, true, (5, 20), Some((200, 100)));

        assert!(matches!(
            events.as_slice(),
            [ClientPaneInputEvent::Mouse {
                position: current,
                ..
            }] if *current == position
        ));
    }

    #[test]
    fn stale_shell_pixel_geometry_downgrades_to_its_canonical_cell() {
        let mut events = vec![ClientPaneInputEvent::Mouse {
            kind: crate::protocol::ClientMouseKind::Moved,
            position: crate::protocol::ClientMousePosition::Pixels {
                x: 121,
                y: 81,
                column: 12,
                row: 4,
            },
            geometry: Some(crate::protocol::ClientMouseGeometry {
                cols: 20,
                rows: 5,
                width_px: 200,
                height_px: 100,
            }),
            modifiers: 0,
            lines: 1,
        }];

        downgrade_ineligible_pixel_mouse(&mut events, true, (6, 20), Some((200, 120)));

        assert!(matches!(
            events.as_slice(),
            [ClientPaneInputEvent::Mouse {
                position: crate::protocol::ClientMousePosition::Cell { column: 12, row: 4 },
                geometry: None,
                ..
            }]
        ));
    }

    fn key(kind: crate::protocol::ClientKeyKind) -> ClientPaneInputEvent {
        ClientPaneInputEvent::Key {
            code: crate::protocol::ClientKeyCode::Char('a'),
            modifiers: 0,
            kind,
            repeat_count: 1,
            shifted_codepoint: None,
            generated_text: None,
            tracks_release: false,
            physical_key_id: None,
            windows_record: None,
        }
    }

    #[tokio::test]
    async fn typing_into_a_pane_stamps_its_last_user_input_and_mouse_or_release_does_not() {
        let (runtime, _rx) =
            crate::terminal::TerminalRuntime::test_with_channel_capacity(20, 5, 16);
        assert_eq!(runtime.last_user_input(), None);
        apply_client_pane_input_events(
            &runtime,
            &[
                ClientPaneInputEvent::Mouse {
                    kind: crate::protocol::ClientMouseKind::Moved,
                    position: crate::protocol::ClientMousePosition::Cell { column: 1, row: 1 },
                    geometry: None,
                    modifiers: 0,
                    lines: 1,
                },
                key(crate::protocol::ClientKeyKind::Release),
            ],
        )
        .unwrap();
        assert_eq!(runtime.last_user_input(), None, "no typing yet");

        let before = std::time::Instant::now();
        apply_client_pane_input_events(&runtime, &[key(crate::protocol::ClientKeyKind::Press)])
            .unwrap();
        let pressed = runtime.last_user_input().expect("a key press stamps");
        assert!(pressed >= before);

        apply_client_pane_input_events(&runtime, &[ClientPaneInputEvent::Paste("x".into())])
            .unwrap();
        assert!(
            runtime.last_user_input().unwrap() >= pressed,
            "a paste stamps"
        );
    }

    #[tokio::test]
    async fn direct_attach_input_stamps_but_an_empty_write_does_not() {
        let (runtime, _rx) =
            crate::terminal::TerminalRuntime::test_with_channel_capacity(20, 5, 16);
        apply_terminal_attach_input(&runtime, Vec::new()).unwrap();
        assert_eq!(runtime.last_user_input(), None);
        apply_terminal_attach_input(&runtime, b"a".to_vec()).unwrap();
        assert!(runtime.last_user_input().is_some());
    }
}
