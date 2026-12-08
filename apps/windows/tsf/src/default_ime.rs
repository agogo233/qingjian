//! 把青简登记成系统的默认输入法：改写用户输入法启动列表（注册表 `Keyboard Layout\Preload`）的第一项，
//! 让每次登录后默认就是青简；再切一次当前会话，装完当场就能打字。
//!
//! 三个入口：
//!
//! - [`set`]：安装完成、设置里「立即设为默认」。
//! - [`ensure`]：Server 登录自启兜底，按配置开关。
//! - [`remove`]：卸载清理（条目残留会让系统默认指向已经删掉的输入法）。
//!
//! 青简的身份（HKL）现向 TSF 查：卸载重装后系统可能重新分配，不能写死。
//! 实现方式与已知边界（安全桌面、按应用记忆输入法）见 docs/notes/crate-notes.md「apps/windows」默认输入法一节。

#[cfg(test)]
mod tests;

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::HKL;
use windows::Win32::UI::TextServices::{
    CLSID_TF_InputProcessorProfiles, ITfInputProcessorProfileMgr, TF_INPUTPROCESSORPROFILE,
    TF_PROFILETYPE_INPUTPROCESSOR,
};

use windows_registry::{CURRENT_USER, Type};

use crate::com::{CLSID_QINGJIAN, GUID_PROFILE, LANGID_ZH_CN};

/// 用户输入法的启动列表：登录时系统按这里的顺序决定默认输入法，第一项是默认。
const PRELOAD: &str = r"Keyboard Layout\Preload";

/// 把青简设为默认输入法并切到当前会话。已经是默认（首位就是青简）时只切当前会话。
pub fn set() -> Result<(), String> {
    let hkl = qingjian_hkl()?;
    let existing = read_preload();
    if existing.first().is_some_and(|first| same_hkl(first, &hkl)) {
        activate();
        return Ok(());
    }
    let promoted = promote(&existing, &hkl);
    write_preload(&promoted).map_err(|error| format!("改写输入法启动列表失败：{error}"))?;
    activate();
    Ok(())
}

/// 登录兜底（Server 每次启动）：开关关着、青简没登记成输入法、已经是默认，三种情况都不动；
/// 其余情况设为默认，失败只记日志，不影响 Server 启动。
pub fn ensure(enabled: bool) {
    if !enabled || is_default() {
        return;
    }
    match set() {
        Ok(()) => tracing::info!("开机后把青简设为默认输入法"),
        Err(error) => tracing::warn!(%error, "开机后设为默认输入法失败，这次会话仍需手动切一次"),
    }
}

/// 系统默认输入法是不是青简（启动列表第一项）。
pub fn is_default() -> bool {
    match qingjian_hkl() {
        Ok(hkl) => read_preload()
            .first()
            .is_some_and(|first| same_hkl(first, &hkl)),
        Err(_) => false,
    }
}

/// 卸载清理：把青简的条目从启动列表里删掉，剩下的按原顺序前移。
/// 青简没登记成输入法时无从删除（调用方在反注册输入法之前调）。
pub fn remove() -> Result<(), String> {
    let hkl = qingjian_hkl()?;
    let kept = remove_hkl(&read_preload(), &hkl);
    write_preload(&kept).map_err(|error| format!("清理输入法启动列表失败：{error}"))
}

/// 拿到青简的身份后，把它的条目提到启动列表第一位，其余保持相对顺序（纯函数）。
fn promote(existing: &[String], hkl: &str) -> Vec<String> {
    let mut promoted = vec![hkl.to_owned()];
    promoted.extend(
        existing
            .iter()
            .filter(|entry| !same_hkl(entry, hkl))
            .cloned(),
    );
    promoted
}

/// 删掉青简的条目，其余按原顺序留下（纯函数；没有匹配时原样返回）。
fn remove_hkl(existing: &[String], hkl: &str) -> Vec<String> {
    existing
        .iter()
        .filter(|entry| !same_hkl(entry, hkl))
        .cloned()
        .collect()
}

/// 当前会话切到青简（等同在输入法栏里选它一次）；失败不阻断，默认输入法已经写好了。
/// TSF 文本服务只有 `ActivateProfile` 能激活，`LoadKeyboardLayoutW` 那套只管传统键盘布局。
fn activate() {
    if let Err(error) = com_activate() {
        tracing::warn!(%error, "当前会话切到青简失败，这次要手动切一次");
    }
}

/// 经 TSF 把青简便认为当前激活的输入法档案。
fn com_activate() -> windows::core::Result<()> {
    com_scope(|| {
        let profiles = manager()?;
        let profile = query(&profiles)?;
        // SAFETY: 句柄、CLSID、GUID 都来自青简登记过的档案。
        unsafe {
            profiles.ActivateProfile(
                TF_PROFILETYPE_INPUTPROCESSOR,
                LANGID_ZH_CN,
                &CLSID_QINGJIAN,
                &GUID_PROFILE,
                profile.hkl,
                0,
            )
        }
    })
}

/// 青简的 HKL 字符串（大写八位十六进制，启动条目的写法）。没登记成输入法时是 Err。
fn qingjian_hkl() -> Result<String, String> {
    com_scope(|| {
        let profiles = manager()?;
        let profile = query(&profiles)?;
        Ok(format!("{:08X}", profile.hkl.0 as usize))
    })
    .map_err(|_| "青简还没有登记成系统输入法，先装好输入法再动默认".to_owned())
}

/// TSF 的输入法档案管理器（与自注册同一个 COM 类）。
fn manager() -> windows::core::Result<ITfInputProcessorProfileMgr> {
    // SAFETY: 进程内 COM 类，regsvr32 同为套间线程模式。
    unsafe { CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER) }
}

/// 查青简的输入法档案（分配的身份就写在 `hkl` 里）。没登记成输入法时 HRESULT 是失败。
fn query(profiles: &ITfInputProcessorProfileMgr) -> windows::core::Result<TF_INPUTPROCESSORPROFILE> {
    // SAFETY: 纯数据结构，zeroed 合法；替代布局给空表示「不限」。
    let mut profile: TF_INPUTPROCESSORPROFILE = unsafe { std::mem::zeroed() };
    unsafe {
        profiles.GetProfile(
            TF_PROFILETYPE_INPUTPROCESSOR,
            LANGID_ZH_CN,
            &CLSID_QINGJIAN,
            &GUID_PROFILE,
            HKL(std::ptr::null_mut()),
            &mut profile,
        )
    }?;
    Ok(profile)
}

/// 跑一次 COM 调用：按套间线程初始化，完了配对反初始化（调用进程已初始化过的除外）。
fn com_scope<T>(body: impl FnOnce() -> windows::core::Result<T>) -> windows::core::Result<T> {
    // SAFETY: 配对反初始化，见 registry 里同样的写法。
    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let result = body();
    if initialized {
        unsafe { CoUninitialize() };
    }
    result
}

/// 读启动列表（键不存在按空返回），按值名里的顺序号排；非数字的名（写坏的）垫底。
fn read_preload() -> Vec<String> {
    let Ok(key) = CURRENT_USER.open(PRELOAD) else {
        return Vec::new();
    };
    let mut numbered: Vec<(usize, String)> = key
        .values()
        .ok()
        .into_iter()
        .flatten()
        .filter(|(_, value)| value.ty() == Type::String)
        .map(|(name, value)| (name.parse::<usize>().unwrap_or(usize::MAX), wide_string(&value)))
        .filter(|(_, hkl)| !hkl.is_empty())
        .collect();
    numbered.sort_by_key(|(order, _)| *order);
    numbered.into_iter().map(|(_, hkl)| hkl).collect()
}

/// 按顺序写回启动列表：顺序号之外的名（写坏的、多出来的）先删，再按 1..n 重写。
fn write_preload(hkls: &[String]) -> windows::core::Result<()> {
    let key = CURRENT_USER.create(PRELOAD)?;
    // 先收名字再删：枚举中途改键会打乱迭代
    let stale: Vec<String> = key
        .values()
        .ok()
        .into_iter()
        .flatten()
        .map(|(name, _)| name)
        .filter(|name| !(1..=hkls.len()).any(|slot| &slot.to_string() == name))
        .collect();
    for name in stale {
        key.remove_value(name)?;
    }
    for (index, hkl) in hkls.iter().enumerate() {
        key.set_string((index + 1).to_string(), hkl)?;
    }
    Ok(())
}

/// 注册表字符串值（宽字符、以 0 结尾）转 String。
fn wide_string(value: &windows_registry::Value) -> String {
    let wide = value.as_wide();
    let end = wide.iter().position(|&unit| unit == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// 比两条启动条目是不是同一个输入法（十六进制大小写视作同一家）。
fn same_hkl(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}