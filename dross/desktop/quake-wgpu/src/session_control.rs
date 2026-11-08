//! The renderer must service Quit even while New Game awaits the server.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Quit,
    Restarted,
}
pub fn parse(bytes: &[u8], handles: usize, restarting: bool) -> anyhow::Result<Message> {
    anyhow::ensure!(handles == 0, "unexpected session capabilities");
    match bytes {
        b"quit" => Ok(Message::Quit),
        b"restarted" if restarting => Ok(Message::Restarted),
        _ => anyhow::bail!("invalid session response"),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quit_preempts_pending_restart() {
        assert_eq!(parse(b"quit", 0, true).unwrap(), Message::Quit);
    }
    #[test]
    fn only_pending_restart_accepts_ack_and_never_capabilities() {
        assert!(parse(b"restarted", 0, false).is_err());
        assert_eq!(parse(b"restarted", 0, true).unwrap(), Message::Restarted);
        assert!(parse(b"quit", 1, true).is_err());
        assert!(parse(b"anything", 0, true).is_err());
    }
}
