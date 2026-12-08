//! 「立即设为默认输入法」：拉起 Server 的同名子命令等它的结果。
//! 写的是系统的用户级设置，必须由当前用户身份跑，设置程序正是这个身份（安装完成页由安装器以原用户身份调）。
//! 装机布局里设置程序与 Server 同目录；开发布局下没有 Server，页面上不给这按钮。

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOCLOSEPROCESS, SEE_MASK_NO_CONSOLE, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// 等 Server 跑完的时间上限：子命令只是改一下启动列表，正常几毫秒；超时就当失败。
const TIMEOUT_MS: u32 = 3000;

/// 进程没退出时查询退出码拿到的值，按失败算。
const STILL_ACTIVE: u32 = 259;

/// 拉起 `qingjian-server.exe --set-default-ime` 等它做完。成功返回 `Ok`，失败给一句人话。
pub fn set_default() -> Result<(), String> {
    let Some(server) = server_exe() else {
        return Err("找不到 Server 程序，无法设为默认输入法".to_owned());
    };
    let file = wide(&server.to_string_lossy());
    let parameters = wide("--set-default-ime");
    let verb = wide("open");
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NO_CONSOLE,
        lpVerb: windows::core::PCWSTR(verb.as_ptr()),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: 宽字符串在语句内存活；结构其余字段是 0 / 空，ShellExecuteExW 只读。
    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|error| format!("起动 Server 失败：{error}"))?;
    let process = info.hProcess;
    if process.is_invalid() {
        return Err("拿不到 Server 进程，无法确认结果".to_owned());
    }
    // SAFETY: 句柄带 SEE_MASK_NOCLOSEPROCESS 回来，本函数负责关上；查询后进程可能还没退。
    let code = unsafe {
        let _ = WaitForSingleObject(process, TIMEOUT_MS);
        let mut code = 0u32;
        let _ = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        std::mem::forget(process); // 防止 Drop 再关一次（CloseHandle 已关闭了）
        code
    };
    if code == 0 {
        Ok(())
    } else if code == STILL_ACTIVE {
        Err("Server 没在预期时间内完成".to_owned())
    } else {
        Err(format!("设为默认输入法失败（退出码 {code}）"))
    }
}

/// 与本设置程序同目录的 `qingjian-server.exe`；没有（开发布局）返回 `None`。
fn server_exe() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.with_file_name("qingjian-server.exe");
    candidate.exists().then_some(candidate)
}

/// 以 0 结尾的宽字符串（Win32 接口的入参）。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}