use shell_manager::pty::Pty;
use std::time::{Duration, Instant};
use windows::Win32::System::Console::{ResizePseudoConsole, COORD};

/// Read PTY output until the child exits and the stream has been quiet briefly.
fn read_until_exit(pty: &Pty, timeout: Duration) -> Vec<u8> {
    let deadline = Instant::now() + timeout;
    let mut out: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    let mut quiet_since = Instant::now();
    while Instant::now() < deadline {
        match pty.available() {
            Ok(n) if n > 0 => {
                let r = pty.read_output(&mut buf).unwrap() as usize;
                out.extend_from_slice(&buf[..r]);
                quiet_since = Instant::now();
            }
            Ok(_) => {
                if !pty.is_running()
                    && Instant::now().duration_since(quiet_since) > Duration::from_millis(300)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
    out
}

/// ConPTY must forward the sequences TUI apps rely on: 24-bit color and
/// synchronized output. The payload also proves the child is really attached to
/// the pseudo console rather than inheriting the host's redirected stdio.
#[test]
fn conpty_forwards_truecolor_and_sync_output() {
    let file = std::env::temp_dir().join(format!("sd-conpty-test-{}.txt", std::process::id()));
    let payload: &[u8] =
        b"\x1b[38;2;12;34;56mTRUECOLOR\x1b[0m\r\n\x1b[?2026hSYNC-FRAME\x1b[?2026l\r\n";
    std::fs::write(&file, payload).unwrap();

    let mut pty = Pty::new(80, 25).unwrap();
    pty.spawn(&format!("cmd.exe /c type \"{}\"", file.display()))
        .unwrap();

    let out = read_until_exit(&pty, Duration::from_secs(10));
    let _ = std::fs::remove_file(&file);

    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("\u{1b}[38;2;12;34;56m"),
        "truecolor SGR did not survive ConPTY: {:?}",
        text
    );
    assert!(
        text.contains("TRUECOLOR"),
        "child output did not reach the pseudo console: {:?}",
        text
    );
    assert!(
        text.contains("\u{1b}[?2026h"),
        "synchronized output mode did not survive ConPTY: {:?}",
        text
    );
}

/// Unicode-aware programs decide on Windows whether the terminal can render
/// Unicode by looking at `TERM`/`WT_SESSION`. A hosted shell that inherits only
/// the registry environment has neither, so Claude Code and other TUIs replace
/// symbols such as `○`, `□` and `☒` with ASCII fallbacks. The pseudo console is
/// a VT terminal, so the child must be told that.
#[test]
fn conpty_child_sees_a_unicode_capable_terminal() {
    let mut pty = Pty::new(80, 25).unwrap();
    pty.spawn("cmd.exe /c echo TERM=%TERM%").unwrap();

    let out = read_until_exit(&pty, Duration::from_secs(10));
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("TERM=xterm-256color"),
        "child did not see a Unicode-capable terminal identity: {:?}",
        text
    );
}

/// Read whatever arrives during `ms`.
fn read_for(pty: &Pty, ms: u64) -> Vec<u8> {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        match pty.available() {
            Ok(n) if n > 0 => {
                let r = pty.read_output(&mut buf).unwrap() as usize;
                out.extend_from_slice(&buf[..r]);
            }
            _ => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    out
}

/// Reattaching repaints the hosted screen by resizing the pseudo console to its
/// current size: ConPTY re-emits the whole screen without changing dimensions,
/// so nothing reflows and the app gets no resize event. A shrink/restore toggle
/// would reflow the buffer and signal a resize, making a shell at its prompt
/// reprint the prompt a row off on every reattach.
#[test]
fn same_size_resize_repaints_without_resizing() {
    let mut pty = Pty::new(80, 25).unwrap();
    pty.spawn("cmd.exe").unwrap();
    let _ = read_for(&pty, 1500);

    let ok = unsafe { ResizePseudoConsole(pty.hpc, COORD { X: 80, Y: 25 }).is_ok() };
    assert!(ok, "same-size ResizePseudoConsole failed");
    let out = read_for(&pty, 500);
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("Microsoft"),
        "same-size resize did not re-emit the screen: {:?}",
        text
    );
    assert!(
        !text.contains("\u{1b}[8;"),
        "same-size resize reported a window resize: {:?}",
        text
    );

    // The wrapper used for client resize requests is a no-op for an unchanged
    // size, so a duplicate resize request never reflows the screen.
    let _ = read_for(&pty, 200);
    pty.resize(80, 25).unwrap();
    let out = read_for(&pty, 300);
    assert!(
        out.is_empty(),
        "unchanged Pty::resize emitted output: {:?}",
        String::from_utf8_lossy(&out)
    );
}
