//! 设默认输入法的纯函数测试。需要真实系统输入法列表 / COM / input.dll 的部分只能在 Windows 真机验。

use super::{drop_zero_hkl, first_of, same_tip, split_multi_z, tip_string};

/// 与 MS 拼音无对应关系的假想标识串，占位用。
const OTHER: &str = "0804:{00000000-1111-2222-3333-444444444444}{55555555-6666-7777-8888-999999999999}";
const US: &str = "0409:00000409";

#[test]
fn tip_string_glues_langid_clsid_profile() {
    // `InstallLayoutOrTip` 的格式：语言号、CLSID、Profile 直拼并各带花括号（CLSID 与 Profile 之间没有冒号）
    assert_eq!(
        tip_string(),
        "0804:{4FDCA82D-E923-49BF-9E75-BB906B93B8BB}{8119F8E0-CF81-423B-9189-C0D7374324B3}"
    );
}

#[test]
fn same_tip_ignores_case() {
    assert!(same_tip("0804:{abcd}{ef01}", "0804:{ABCD}{EF01}"));
    assert!(!same_tip("0804:{abcd}{ef01}", "0409:{abcd}{ef01}"));
}

#[test]
fn drop_zero_hkl_removes_legacy_garbage_and_keeps_order() {
    // 旧版把空身份写进启动列表第一项；删掉后其余按原顺序前移即恢复原状
    assert_eq!(
        drop_zero_hkl(&["00000000".to_owned(), US.to_owned(), OTHER.to_owned()]),
        vec![US.to_owned(), OTHER.to_owned()]
    );
}

#[test]
fn drop_zero_hkl_without_match_is_unchanged() {
    assert_eq!(
        drop_zero_hkl(&[US.to_owned(), OTHER.to_owned()]),
        vec![US.to_owned(), OTHER.to_owned()]
    );
}

#[test]
fn split_multi_z_cuts_segments_between_nulls() {
    let wide: Vec<u16> = ["zh-Hans-CN", "en-US"]
        .into_iter()
        .flat_map(|item| item.encode_utf16().chain([0]))
        .chain([0])
        .collect();
    assert_eq!(
        split_multi_z(&wide),
        vec!["zh-Hans-CN".to_owned(), "en-US".to_owned()]
    );
}

#[test]
fn split_multi_z_of_empty_data_is_empty() {
    assert!(split_multi_z(&[0, 0]).is_empty());
}

#[test]
fn first_of_true_when_ours_has_the_least_order() {
    let tip = tip_string();
    let inputs = vec![
        (OTHER.to_owned(), 2),
        (tip.clone(), 1),
        (US.to_owned(), 3),
    ];
    assert!(first_of(&inputs, &tip));
}

#[test]
fn first_of_false_when_someone_else_comes_first() {
    let tip = tip_string();
    let inputs = vec![
        (OTHER.to_owned(), 1),
        (tip.clone(), 2),
        (US.to_owned(), 3),
    ];
    assert!(!first_of(&inputs, &tip));
}

#[test]
fn first_of_false_when_absent_or_empty() {
    let tip = tip_string();
    assert!(!first_of(&[(OTHER.to_owned(), 1)], &tip));
    assert!(!first_of(&[], &tip));
}
