//! Progress line truncation: tool lines keep the label and the
//! argument's tail; text lines cut the end; the card body keeps the newest whole lines.

use bot::live_progress::{tail_block, truncate_line};

fn chars(text: &str) -> usize {
    text.chars().count()
}

#[test]
fn tool_line_keeps_label_and_tail() {
    let line = "🔧 Bash     cd \"/c/1/repo/scripts\" && python probe.py --model Qwen3 --last-arg";
    let out = truncate_line(line, 40);
    assert_eq!(chars(&out), 40);
    assert!(out.starts_with("🔧 Bash     …"), "{out}");
    assert!(out.ends_with("--last-arg"), "{out}");
}

#[test]
fn short_tool_line_untouched() {
    assert_eq!(truncate_line("🔧 Read     a.py", 40), "🔧 Read     a.py");
}

#[test]
fn text_line_still_cut_at_end() {
    let out = truncate_line(&format!("💬 {}", "x".repeat(50)), 20);
    assert_eq!(chars(&out), 20);
    assert!(out.ends_with('…') && out.starts_with("💬 "), "{out}");
}

#[test]
fn backticks_replaced() {
    let line = format!("🔧 Bash     echo `date`{}", "y".repeat(50));
    assert!(!truncate_line(&line, 30).contains('`'));
}

#[test]
fn tail_block_keeps_newest_lines() {
    let lines: Vec<String> = (0..20)
        .map(|i| format!("🔧 Bash     step{i:02} {}", "x".repeat(30)))
        .collect();
    let out = tail_block(&lines, 200);
    assert!(chars(&out) <= 200, "{}", chars(&out));
    assert!(out.starts_with("…\n"), "{out}");
    assert!(out.contains("step19") && !out.contains("step00"), "{out}");
    let second = out.split('\n').nth(1).unwrap();
    let number = second.split_once(". ").unwrap().0;
    assert!(
        number.chars().all(|c| c.is_ascii_digit()),
        "mid-line cut: {second}"
    );
}

#[test]
fn tail_block_short_untouched() {
    assert_eq!(
        tail_block(&["a".to_owned(), "b".to_owned()], 200),
        "1. a\n2. b"
    );
}
