use calloop::{
    EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory,
    generic::Generic,
    ping::{Ping, PingSource, make_ping},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
    net::{Shutdown, shutdown},
};
use std::{
    io::{self, PipeReader, PipeWriter},
    os::unix::{
        io::OwnedFd,
        net::{UnixListener, UnixStream},
    },
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread,
};

/// Connections accepted and not yet given to the event loop.
const QUEUE: usize = 4;

/// Time without trying again after an error: usually there are no free file descriptors.
const RETRY: Timespec = Timespec {
    tv_sec: 1,
    tv_nsec: 0,
};

/// Security context listener event source.
///
/// This implements [`EventSource`] and may be inserted into an event loop.
///
/// The connections are accepted in a thread of its own. The client shares the file description of the
/// listening socket, so it can clear `O_NONBLOCK` right before `accept`, or take the connection which
/// `poll` announced: `accept` can always block, and it must not block the event loop.
#[derive(Debug)]
pub struct SecurityContextListenerSource {
    accepted: Receiver<io::Result<UnixStream>>,
    ready: PingSource,
    wake: Ping,
    close_fd: Generic<OwnedFd>,
    /// The socket of the thread, to end an `accept` that the client made block.
    listener: UnixListener,
    /// Closing it ends the thread.
    _running: PipeWriter,
}

impl Drop for SecurityContextListenerSource {
    fn drop(&mut self) {
        // Nobody else accepts from it: the client gave it for this context.
        let _ = shutdown(&self.listener, Shutdown::Both);
    }
}

impl SecurityContextListenerSource {
    pub(super) fn new(listen_fd: UnixListener, close_fd: OwnedFd) -> io::Result<Self> {
        listen_fd.set_nonblocking(true)?;
        let (stopped, running) = io::pipe()?;
        let (wake, ready) = make_ping()?;
        let (sender, accepted) = sync_channel(QUEUE);
        let listener = listen_fd.try_clone()?;
        let thread_wake = wake.clone();
        thread::Builder::new()
            .name("sandbox-accept".into())
            .stack_size(128 * 1024)
            .spawn(move || accept_connections(listen_fd, stopped, sender, thread_wake))?;
        // close_fd.set_nonblocking(true);
        // XXX POLLHUP
        let close_fd = Generic::new(close_fd, Interest::READ, Mode::Level);
        Ok(Self {
            accepted,
            ready,
            wake,
            close_fd,
            listener,
            _running: running,
        })
    }
}

/// Accepts connections until the source is dropped, which also ends an `accept` that the client made block.
fn accept_connections(
    listener: UnixListener,
    stopped: PipeReader,
    sender: SyncSender<io::Result<UnixStream>>,
    wake: Ping,
) {
    loop {
        let mut fds = [
            PollFd::new(&listener, PollFlags::IN | PollFlags::RDHUP),
            PollFd::new(&stopped, PollFlags::IN),
        ];
        match poll(&mut fds, None) {
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(err) => {
                let _ = sender.send(Err(err.into()));
                wake.ping();
                return;
            }
        }
        if !fds[1].revents().is_empty() {
            return;
        }
        let accepted = listener.accept().map(|(stream, _)| stream);
        let failed = accepted.is_err();
        if let Err(err) = &accepted {
            // The client can shut the socket down: it is always ready then, and nobody can connect.
            let over = PollFlags::RDHUP | PollFlags::HUP | PollFlags::ERR;
            if fds[0].revents().intersects(over) {
                return;
            }
            if err.kind() == io::ErrorKind::WouldBlock {
                continue;
            }
        }
        // It waits while the queue is full.
        if sender.send(accepted).is_err() {
            return;
        }
        wake.ping();
        if failed {
            let mut stop = [PollFd::new(&stopped, PollFlags::IN)];
            if !matches!(poll(&mut stop, Some(&RETRY)), Ok(0) | Err(Errno::INTR)) {
                return;
            }
        }
    }
}

impl EventSource for SecurityContextListenerSource {
    type Event = UnixStream;
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;

    fn process_events<F: FnMut(Self::Event, &mut ())>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> io::Result<PostAction> {
        let accepted = &self.accepted;
        let mut more = false;
        let mut result = Ok(());
        self.ready
            .process_events(readiness, token, |(), &mut ()| {
                more = true;
                for _ in 0..QUEUE {
                    match accepted.try_recv() {
                        Ok(Ok(stream)) => callback(stream, &mut ()),
                        Ok(Err(err)) => {
                            result = Err(err);
                            break;
                        }
                        Err(_) => {
                            more = false;
                            break;
                        }
                    }
                }
            })
            .map_err(io::Error::other)?;
        if more {
            self.wake.ping();
        }
        result?;

        self.close_fd
            .process_events(readiness, token, |_, _fd| Ok(PostAction::Remove))
    }

    fn register(&mut self, poll: &mut Poll, token_factory: &mut TokenFactory) -> calloop::Result<()> {
        self.ready.register(poll, token_factory)?;
        self.close_fd.register(poll, token_factory)
    }

    fn reregister(&mut self, poll: &mut Poll, token_factory: &mut TokenFactory) -> calloop::Result<()> {
        self.ready.reregister(poll, token_factory)?;
        self.close_fd.reregister(poll, token_factory)
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.close_fd.unregister(poll)?;
        self.ready.unregister(poll)
    }
}
