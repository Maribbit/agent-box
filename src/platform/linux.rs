//! Unix / Linux helpers (term snapshot, signal delivery, nesting inspection).

use std::fs;

use crate::launcher::parse_agent_box_scope_from_proc_cgroup;

/// Reads `/proc/self/cgroup` to detect whether the current process is already inside an `agent-box-*.scope`.
pub fn detect_os_nesting() -> Option<String> {
    let content = fs::read_to_string("/proc/self/cgroup").ok()?;
    parse_agent_box_scope_from_proc_cgroup(&content)
}
