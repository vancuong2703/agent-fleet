//! Interactive ConPTY session manager for `/ws/pty` takeover and `/ws/terminal` sessions (Wave 0 stub — Worker 1D implements).
#![allow(dead_code)]

#[derive(Clone, Debug)]
pub struct PtyTarget {
    pub cmd: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
}
