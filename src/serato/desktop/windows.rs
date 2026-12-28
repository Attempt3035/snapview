//! Foreground-only Windows keyboard handoff. Never activate a window or
//! overwrite the clipboard. SendInput is session-wide, so check each batch.
use super::{Receiver, wait};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub(super) struct Target {
    window: HWND,
    pid: u32,
}

fn identify(window: HWND) -> Option<Target> {
    // SAFETY: all HWNDs come from user32. Invalidated windows fail these
    // queries. The process handle is closed immediately after reading its name.
    unsafe {
        if IsWindowVisible(window) == 0 || !GetWindow(window, GW_OWNER).is_null() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut length = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut length);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..length as usize]);
        let name = path.rsplit('\\').next()?;
        if !["Serato DJ Pro.exe", "SeratoDJ.exe", "Serato DJ.exe"]
            .iter()
            .any(|s| name.eq_ignore_ascii_case(s))
        {
            return None;
        }
        let mut title = [0; 128];
        let n = GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32);
        String::from_utf16_lossy(&title[..n as usize])
            .contains("Serato DJ Pro")
            .then_some(Target { window, pid })
    }
}

pub(super) fn find() -> Result<Target, String> {
    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> i32 {
        if let Some(target) = identify(window) {
            // SAFETY: EnumWindows calls synchronously with our Vec pointer.
            unsafe { (&mut *(data as *mut Vec<Target>)).push(target) };
        }
        1
    }
    let mut targets = Vec::<Target>::new();
    unsafe {
        EnumWindows(Some(visit), std::ptr::from_mut(&mut targets) as LPARAM);
    }
    match targets.len() {
        1 => Ok(targets.remove(0)),
        0 => Err("Serato DJ Pro main window not found. Run both apps normally.".into()),
        _ => Err("Multiple Serato windows found. Close extra windows and retry.".into()),
    }
}

pub(super) fn frontmost(target: &Target) -> bool {
    let mut pid = 0;
    unsafe {
        GetForegroundWindow() == target.window
            && GetWindowThreadProcessId(target.window, &mut pid) != 0
            && pid == target.pid
            && IsWindowEnabled(target.window) != 0
    }
}

fn key(code: u16, text: bool, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: if text { 0 } else { code },
                wScan: if text { code } else { 0 },
                dwFlags: (if text { KEYEVENTF_UNICODE } else { 0 })
                    | (if up { KEYEVENTF_KEYUP } else { 0 }),
                ..Default::default()
            },
        },
    }
}

fn send(target: &Target, stop: &Receiver<()>, inputs: &[INPUT]) -> Result<(), String> {
    wait(stop, 0)?;
    if [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|&vk| unsafe { GetAsyncKeyState(vk.into()) < 0 })
    {
        return Err("Release modifier keys and retry".into());
    }
    if !frontmost(target) {
        return Err("Serato lost focus".into());
    }
    // SAFETY: the slice holds complete INPUT records for this synchronous call.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent as usize != inputs.len() {
        return Err(
            "Windows blocked input. Run both apps without administrator privileges.".into(),
        );
    }
    Ok(())
}

pub(super) fn search(target: &Target, query: &str, stop: &Receiver<()>) -> Result<(), String> {
    if query.is_empty() || query.encode_utf16().count() > 255 || query.chars().any(char::is_control)
    {
        return Err("Unsupported search text".into());
    }
    for vk in [VK_F, VK_A] {
        send(
            target,
            stop,
            &[
                key(VK_CONTROL, false, false),
                key(vk, false, false),
                key(vk, false, true),
                key(VK_CONTROL, false, true),
            ],
        )?;
        wait(stop, 75)?;
    }
    let text: Vec<_> = query
        .encode_utf16()
        .flat_map(|unit| [key(unit, true, false), key(unit, true, true)])
        .collect();
    send(target, stop, &text)
}

pub(super) fn confirm(target: &Target, stop: &Receiver<()>) -> Result<(), String> {
    send(
        target,
        stop,
        &[key(VK_RETURN, false, false), key(VK_RETURN, false, true)],
    )
}
