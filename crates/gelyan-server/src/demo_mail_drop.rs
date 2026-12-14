//! Demo-only mail drop: on a disposable demo stack, every message the capture transport accepts
//! is also written as a plain-text file, so a manual tester or the E2E suite reads the real link
//! the shop sent instead of rebuilding it.
//!
//! Enabled only when the server runs in demo mode **and** `GELYAN_DEMO_MAIL_DIR` names a
//! directory; production never writes a message to disk. Files are `0600`, named after the
//! message id, and hold the recipient, the subject and the plain-text body (no attachment).

use std::path::PathBuf;
use std::sync::Arc;

use gelyan_ext::{
    CaptureEmailTransport, EmailMessage, EmailRoute, EmailSendReceipt, EmailTransport,
    EmailTransportError,
};

pub struct DemoMailDrop {
    inner: Arc<CaptureEmailTransport>,
    dir: PathBuf,
}

impl DemoMailDrop {
    pub fn new(inner: Arc<CaptureEmailTransport>, dir: PathBuf) -> Self {
        Self { inner, dir }
    }

    fn file_name(message_id: &str) -> String {
        let safe: String = message_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .take(120)
            .collect();
        format!("{safe}.txt")
    }

    fn write(&self, message: &EmailMessage) -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(&self.dir)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(self.dir.join(Self::file_name(&message.message_id)))?;
        write!(
            file,
            "To: {}\nSubject: {}\nMessage-ID: {}\n\n{}\n",
            message.to, message.subject, message.message_id, message.text_body
        )
    }
}

#[async_trait::async_trait]
impl EmailTransport for DemoMailDrop {
    fn code(&self) -> &'static str {
        self.inner.code()
    }

    async fn send(
        &self,
        route: &EmailRoute,
        message: &EmailMessage,
    ) -> Result<EmailSendReceipt, EmailTransportError> {
        if let Err(err) = self.write(message) {
            // The drop is a convenience: the message is still accepted by the capture.
            tracing::warn!(error = %err.kind(), "demo mail drop could not write the message");
        }
        self.inner.send(route, message).await
    }
}

#[cfg(test)]
mod tests {
    use super::DemoMailDrop;

    #[test]
    fn file_names_cannot_leave_the_directory() {
        assert_eq!(
            DemoMailDrop::file_name("../../etc/passwd"),
            "______etc_passwd.txt"
        );
        assert_eq!(DemoMailDrop::file_name("abc-123@shop"), "abc-123_shop.txt");
    }
}
