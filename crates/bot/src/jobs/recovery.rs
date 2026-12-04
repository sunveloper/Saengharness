//! What a job left behind across a bot restart: its result from the output files.
//! Doc: docs/jobs.md "Pending recovery".

use crate::model_resolve::{AGY, CLAUDE};

/// Both output files empty: nothing to recover.
pub fn recovery_empty() -> &'static str {
    crate::t!(
        th: "⚠️ บอทรีสตาร์ทกลางงาน กู้คืนผลลัพธ์ไม่ได้ (ไม่มีผลลัพธ์ค้างอยู่ในไฟล์)",
        en: "⚠️ The bot restarted mid-job and the result could not be recovered (no output left in the files)"
    )
}

/// The answer in a dead job's stdout / stderr, parsed per backend; other backends stay raw.
pub fn recovery_result(backend: &str, stdout: &str, stderr: &str) -> String {
    if stdout.trim().is_empty() && stderr.trim().is_empty() {
        return recovery_empty().to_owned();
    }
    match backend {
        CLAUDE => crate::claude::stream::parse_claude_result(stdout, stderr).reply,
        AGY => crate::agy::stream::parse_result(stdout, stderr),
        _ if stdout.trim().is_empty() => stderr.trim().to_owned(),
        _ => stdout.trim().to_owned(),
    }
}
