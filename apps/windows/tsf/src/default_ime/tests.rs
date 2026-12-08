//! 启动列表重排的纯函数测试。需要真实 COM / 注册表的部分（取身份、写注册表）只在 Windows 真机验。

use super::{promote, remove_hkl, same_hkl};

const ZH_HANS: &str = "E0010804";
const US: &str = "00000409";
const PINYIN: &str = "E0200804";

#[test]
fn promote_inserts_at_front_when_absent() {
    assert_eq!(
        promote(&["00000409".to_owned(), PINYIN.to_owned()], ZH_HANS),
        vec![ZH_HANS.to_owned(), "00000409".to_owned(), PINYIN.to_owned()]
    );
}

#[test]
fn promote_from_middle_keeps_the_rest_in_order() {
    assert_eq!(
        promote(&["00000409".to_owned(), PINYIN.to_owned(), US.to_owned()], PINYIN),
        vec![PINYIN.to_owned(), "00000409".to_owned(), US.to_owned()]
    );
}

#[test]
fn promote_already_first_is_a_noop() {
    assert_eq!(
        promote(&[US.to_owned(), PINYIN.to_owned()], US),
        vec![US.to_owned(), PINYIN.to_owned()]
    );
}

#[test]
fn promote_empty_list_gets_one_entry() {
    assert_eq!(promote(&[], US), vec![US.to_owned()]);
}

#[test]
fn promote_drops_duplicates_when_promoting() {
    // 同一个输入法列了两次（异常状态）时提位只留一条
    assert_eq!(
        promote(&[US.to_owned(), PINYIN.to_owned(), US.to_owned()], US),
        vec![US.to_owned(), PINYIN.to_owned()]
    );
}

#[test]
fn remove_keeps_the_rest_in_order() {
    assert_eq!(
        remove_hkl(
            &[ZH_HANS.to_owned(), "00000409".to_owned(), PINYIN.to_owned()],
            ZH_HANS
        ),
        vec!["00000409".to_owned(), PINYIN.to_owned()]
    );
}

#[test]
fn remove_without_match_is_unchanged() {
    assert_eq!(
        remove_hkl(&[US.to_owned(), PINYIN.to_owned()], ZH_HANS),
        vec![US.to_owned(), PINYIN.to_owned()]
    );
}

#[test]
fn remove_all_leaves_an_empty_list() {
    assert_eq!(remove_hkl(&[US.to_owned()], US), Vec::<String>::new());
}

#[test]
fn same_hkl_ignores_case() {
    assert!(same_hkl("e0010804", "E0010804"));
    assert!(!same_hkl("e0010804", "e0200804"));
}