//! Console and service stop requests in place of Unix signals.
use std::io;

#[derive(Clone, Copy)]
pub(crate) struct SignalKind(());

impl SignalKind {
    pub(crate) const fn terminate() -> Self {
        Self(())
    }
}

/// Completes when Windows asks the process to stop.
pub(crate) struct Signal {
    close: tokio::signal::windows::CtrlClose,
    interrupt: tokio::signal::windows::CtrlBreak,
    shutdown: tokio::signal::windows::CtrlShutdown,
}

pub(crate) fn signal(_kind: SignalKind) -> io::Result<Signal> {
    Ok(Signal {
        close: tokio::signal::windows::ctrl_close()?,
        interrupt: tokio::signal::windows::ctrl_break()?,
        shutdown: tokio::signal::windows::ctrl_shutdown()?,
    })
}

impl Signal {
    pub(crate) async fn recv(&mut self) -> Option<()> {
        tokio::select! {
            value = self.close.recv() => value,
            value = self.interrupt.recv() => value,
            value = self.shutdown.recv() => value,
        }
    }
}
