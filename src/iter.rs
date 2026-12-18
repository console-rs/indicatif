use std::borrow::Cow;
use std::io::{self, IoSliceMut};
use std::iter::FusedIterator;
#[cfg(feature = "tokio")]
use std::pin::Pin;
#[cfg(feature = "tokio")]
use std::task::{Context, Poll};
use std::time::Duration;

#[cfg(feature = "tokio")]
use tokio::io::{ReadBuf, SeekFrom};

use crate::progress_bar::ProgressBar;
use crate::state::ProgressFinish;
use crate::style::ProgressStyle;

/// Wraps an iterator to display its progress.
pub trait ProgressIterator
where
    Self: Sized + Iterator,
{
    /// Wrap an iterator with default styling. Uses [`Iterator::size_hint()`] to get length.
    /// Returns `Some(..)` only if `size_hint.1` is [`Some`]. If you want to create a progress bar
    /// even if `size_hint.1` returns [`None`] use [`progress_count()`](ProgressIterator::progress_count)
    /// or [`progress_with()`](ProgressIterator::progress_with) instead.
    fn try_progress(self) -> Option<ProgressBarIter<Self>> {
        self.size_hint()
            .1
            .map(|len| self.progress_count(u64::try_from(len).unwrap()))
    }

    /// Wrap an iterator with default styling.
    fn progress(self) -> ProgressBarIter<Self>
    where
        Self: ExactSizeIterator,
    {
        let len = u64::try_from(self.len()).unwrap();
        self.progress_count(len)
    }

    /// Wrap an iterator with an explicit element count.
    fn progress_count(self, len: u64) -> ProgressBarIter<Self> {
        self.progress_with(ProgressBar::new(len))
    }

    /// Wrap an iterator with a custom progress bar.
    fn progress_with(self, progress: ProgressBar) -> ProgressBarIter<Self>;

    /// Wrap an iterator with a progress bar and style it.
    fn progress_with_style(self, style: crate::ProgressStyle) -> ProgressBarIter<Self>
    where
        Self: ExactSizeIterator,
    {
        let len = u64::try_from(self.len()).unwrap();
        let bar = ProgressBar::new(len).with_style(style);
        self.progress_with(bar)
    }
}

/// Wraps an iterator to display its progress.
#[derive(Debug)]
pub struct ProgressBarIter<T> {
    pub(crate) it: T,
    pub progress: ProgressBar,
    pub(crate) seek_max: SeekMax,
}

impl<T> ProgressBarIter<T> {
    /// Builder-like function for setting underlying progress bar's style.
    ///
    /// See [`ProgressBar::with_style()`].
    pub fn with_style(mut self, style: ProgressStyle) -> Self {
        self.progress = self.progress.with_style(style);
        self
    }

    /// Builder-like function for setting underlying progress bar's prefix.
    ///
    /// See [`ProgressBar::with_prefix()`].
    pub fn with_prefix(mut self, prefix: impl Into<Cow<'static, str>>) -> Self {
        self.progress = self.progress.with_prefix(prefix);
        self
    }

    /// Builder-like function for setting underlying progress bar's message.
    ///
    /// See [`ProgressBar::with_message()`].
    pub fn with_message(mut self, message: impl Into<Cow<'static, str>>) -> Self {
        self.progress = self.progress.with_message(message);
        self
    }

    /// Builder-like function for setting underlying progress bar's position.
    ///
    /// See [`ProgressBar::with_position()`].
    pub fn with_position(mut self, position: u64) -> Self {
        self.progress = self.progress.with_position(position);
        self
    }

    /// Builder-like function for setting underlying progress bar's elapsed time.
    ///
    /// See [`ProgressBar::with_elapsed()`].
    pub fn with_elapsed(mut self, elapsed: Duration) -> Self {
        self.progress = self.progress.with_elapsed(elapsed);
        self
    }

    /// Builder-like function for setting underlying progress bar's finish behavior.
    ///
    /// See [`ProgressBar::with_finish()`].
    pub fn with_finish(mut self, finish: ProgressFinish) -> Self {
        self.progress = self.progress.with_finish(finish);
        self
    }
}

impl<S, T: Iterator<Item = S>> Iterator for ProgressBarIter<T> {
    type Item = S;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.it.next();

        if item.is_some() {
            self.progress.inc(1);
        } else {
            self.progress.state().finish_if_needed();
        }

        item
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.it.size_hint()
    }
}

impl<T: ExactSizeIterator> ExactSizeIterator for ProgressBarIter<T> {
    fn len(&self) -> usize {
        self.it.len()
    }
}

impl<T: DoubleEndedIterator> DoubleEndedIterator for ProgressBarIter<T> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let item = self.it.next_back();

        if item.is_some() {
            self.progress.inc(1);
        } else {
            self.progress.state().finish_if_needed();
        }

        item
    }
}

impl<T: FusedIterator> FusedIterator for ProgressBarIter<T> {}

impl<R: io::Read> io::Read for ProgressBarIter<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let inc = self.it.read(buf)?;
        self.progress.set_position(
            self.seek_max
                .update_seq(self.progress.position(), inc as u64),
        );
        Ok(inc)
    }

    fn read_vectored(&mut self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        let inc = self.it.read_vectored(bufs)?;
        self.progress.set_position(
            self.seek_max
                .update_seq(self.progress.position(), inc as u64),
        );
        Ok(inc)
    }

    fn read_to_string(&mut self, buf: &mut String) -> io::Result<usize> {
        let inc = self.it.read_to_string(buf)?;
        self.progress.set_position(
            self.seek_max
                .update_seq(self.progress.position(), inc as u64),
        );
        Ok(inc)
    }
}

impl<R: io::BufRead> io::BufRead for ProgressBarIter<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.it.fill_buf()
    }

    fn consume(&mut self, amt: usize) {
        self.it.consume(amt);
        self.progress.set_position(
            self.seek_max
                .update_seq(self.progress.position(), amt.try_into().unwrap()),
        );
    }
}

impl<S: io::Seek> io::Seek for ProgressBarIter<S> {
    fn seek(&mut self, f: io::SeekFrom) -> io::Result<u64> {
        self.it.seek(f).inspect(|&pos| {
            if f != io::SeekFrom::Current(0) {
                // this kind of seek is used to find the current position, but does not alter it
                // generally equivalent to stream_position()
                self.progress.set_position(self.seek_max.update_seek(pos));
            }
        })
    }
    // Pass this through to preserve optimizations that the inner I/O object may use here
    // Also avoid sending a set_position update when the position hasn't changed
    fn stream_position(&mut self) -> io::Result<u64> {
        self.it.stream_position()
    }
}

/// Calculates a more stable visual position from jittery seeks to show to the user.
///
/// Holds the maximum position encountered out of the last HISTORY read/write positions.
/// Drops history when only sequential operations are performed RESET times in a row.
#[derive(Debug, Default)]
pub(crate) struct SeekMax<const RESET: u8 = 5, const HISTORY: usize = 10> {
    buf: Option<(Box<MaxRingBuf<HISTORY>>, u8)>,
}

impl<const RESET: u8, const HISTORY: usize> SeekMax<RESET, HISTORY> {
    fn update_seq(&mut self, prev_pos: u64, delta: u64) -> u64 {
        let new_pos = prev_pos + delta;
        let Some((buf, seq)) = &mut self.buf else {
            return new_pos;
        };

        *seq += 1;
        if *seq >= RESET {
            self.buf = None;
            return new_pos;
        }

        buf.update(new_pos);
        buf.max()
    }

    fn update_seek(&mut self, newpos: u64) -> u64 {
        let (b, seq) = self
            .buf
            .get_or_insert_with(|| (Box::new(MaxRingBuf::<HISTORY>::default()), 0));
        *seq = 0;
        b.update(newpos);
        b.max()
    }
}

/// Ring buffer that remembers the maximum contained value.
#[derive(Debug)]
struct MaxRingBuf<const HISTORY: usize = 10> {
    history: [u64; HISTORY],
    head: u8,    // must be < HISTORY
    max_pos: u8, // must be < HISTORY
}

impl<const HISTORY: usize> MaxRingBuf<HISTORY> {
    /// Updates internal bookkeeping to remember the maximum value
    ///
    /// Updates that overwrite the position the maximum was stored in with a smaller number do a
    /// seek of the buffer, searching for the new maximum. This only happens on average each
    /// 1 / HISTORY and has a cost of HISTORY, therefore amortizing to O(1).
    ///
    /// In case there is some linear increase with jitter, as expected in this specific use-case,
    /// as long as there is one bigger update each HISTORY updates the scan is never triggered at all.
    ///
    /// Worst case would be linearly decreasing values, which is still O(1).
    fn update(&mut self, new: u64) {
        let head = usize::from(self.head) % self.history.len();
        let max_pos = usize::from(self.max_pos) % self.history.len();
        let prev_max = self.history[max_pos];
        self.history[head] = new;

        if new > prev_max {
            // This is now the new maximum
            self.max_pos = self.head;
        } else if self.max_pos == self.head && new < prev_max {
            // This was the maximum and may not be anymore
            // do a linear seek to find the new maximum
            let (idx, _val) = self
                .history
                .iter()
                .enumerate()
                .max_by_key(|(_, v)| *v)
                .expect("array has fixded size > 0");
            // invariant_m: idx is from an enumeration of history
            self.max_pos = idx as u8;
        }

        self.head = (self.head + 1) % (self.history.len() as u8);
    }

    fn max(&self) -> u64 {
        // exploit invariant_m to eliminate bounds checks & panic code path
        self.history[self.max_pos as usize % self.history.len()]
    }
}

impl<const HISTORY: usize> Default for MaxRingBuf<HISTORY> {
    fn default() -> Self {
        assert!(HISTORY <= u8::MAX.into());
        assert!(HISTORY > 0);
        Self {
            history: [0; HISTORY],
            head: 0,
            max_pos: 0,
        }
    }
}

#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
impl<W: tokio::io::AsyncWrite + Unpin> tokio::io::AsyncWrite for ProgressBarIter<W> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.it).poll_write(cx, buf).map(|poll| {
            poll.inspect(|&inc| {
                let pos = self.progress.position();
                let new = self.seek_max.update_seq(pos, inc as u64);
                self.progress.set_position(new);
            })
        })
    }

    fn is_write_vectored(&self) -> bool {
        self.it.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.it)
            .poll_write_vectored(cx, bufs)
            .map(|res| {
                res.inspect(|&inc| {
                    let pos = self.progress.position();
                    let new = self.seek_max.update_seq(pos, inc as u64);
                    self.progress.set_position(new);
                })
            })
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.it).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.it).poll_shutdown(cx)
    }
}

#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
impl<W: tokio::io::AsyncRead + Unpin> tokio::io::AsyncRead for ProgressBarIter<W> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let prev_len = buf.filled().len() as u64;
        let poll = Pin::new(&mut self.it).poll_read(cx, buf);
        if let Poll::Ready(_e) = &poll {
            let inc = buf.filled().len() as u64 - prev_len;
            let pos = self.progress.position();
            let new = self.seek_max.update_seq(pos, inc);
            self.progress.set_position(new);
        }
        poll
    }
}

#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
impl<W: tokio::io::AsyncSeek + Unpin> tokio::io::AsyncSeek for ProgressBarIter<W> {
    fn start_seek(mut self: Pin<&mut Self>, position: SeekFrom) -> io::Result<()> {
        Pin::new(&mut self.it).start_seek(position)
    }

    fn poll_complete(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<u64>> {
        let poll = Pin::new(&mut self.it).poll_complete(cx);
        if let Poll::Ready(Ok(pos)) = &poll {
            let new = self.seek_max.update_seek(*pos);
            self.progress.set_position(new);
        }

        poll
    }
}

#[cfg(feature = "tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio")))]
impl<W: tokio::io::AsyncBufRead + Unpin + tokio::io::AsyncRead> tokio::io::AsyncBufRead
    for ProgressBarIter<W>
{
    fn poll_fill_buf(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<&[u8]>> {
        let this = self.get_mut();
        Pin::new(&mut this.it).poll_fill_buf(cx)
    }

    fn consume(mut self: Pin<&mut Self>, amt: usize) {
        Pin::new(&mut self.it).consume(amt);
        let pos = self.progress.position();
        let new = self.seek_max.update_seq(pos, amt as u64);
        self.progress.set_position(new);
    }
}

#[cfg(feature = "futures")]
#[cfg_attr(docsrs, doc(cfg(feature = "futures")))]
impl<S: futures_core::Stream + Unpin> futures_core::Stream for ProgressBarIter<S> {
    type Item = S::Item;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let item = std::pin::Pin::new(&mut this.it).poll_next(cx);
        match &item {
            std::task::Poll::Ready(Some(_)) => this.progress.inc(1),
            std::task::Poll::Ready(None) => this.progress.state().finish_if_needed(),
            std::task::Poll::Pending => {}
        }
        item
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.it.size_hint()
    }
}

#[cfg(feature = "futures")]
#[cfg_attr(docsrs, doc(cfg(feature = "futures")))]
impl<S: futures_core::FusedStream + Unpin> futures_core::FusedStream for ProgressBarIter<S> {
    fn is_terminated(&self) -> bool {
        self.it.is_terminated()
    }
}

impl<W: io::Write> io::Write for ProgressBarIter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.it.write(buf).inspect(|&inc| {
            self.progress.set_position(
                self.seek_max
                    .update_seq(self.progress.position(), inc as u64),
            );
        })
    }

    fn write_vectored(&mut self, bufs: &[io::IoSlice]) -> io::Result<usize> {
        self.it.write_vectored(bufs).inspect(|&inc| {
            self.progress.set_position(
                self.seek_max
                    .update_seq(self.progress.position(), inc as u64),
            );
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.it.flush()
    }

    // write_fmt can not be captured with reasonable effort.
    // as it uses write_all internally by default that should not be a problem.
    // fn write_fmt(&mut self, fmt: fmt::Arguments) -> io::Result<()>;
}

impl<S, T: Iterator<Item = S>> ProgressIterator for T {
    fn progress_with(self, progress: ProgressBar) -> ProgressBarIter<Self> {
        ProgressBarIter {
            it: self,
            progress,
            seek_max: SeekMax::default(),
        }
    }
}

#[cfg(test)]
mod test {
    use crate::iter::{ProgressBarIter, ProgressIterator};
    use crate::progress_bar::ProgressBar;
    use crate::ProgressStyle;

    #[test]
    fn wrapped_iterators_preserve_size_hints() {
        let mut exact = (0..5).progress_with(ProgressBar::hidden());
        assert_eq!(exact.size_hint(), (5, Some(5)));
        assert_eq!(exact.next(), Some(0));
        assert_eq!(exact.next_back(), Some(4));
        assert_eq!(exact.size_hint(), (3, Some(3)));

        let filtered = (0..5).filter(|n| n % 2 == 0);
        let hint = filtered.size_hint();
        assert_eq!(
            filtered.progress_with(ProgressBar::hidden()).size_hint(),
            hint
        );
    }

    #[cfg(feature = "futures")]
    #[test]
    fn wrapped_streams_preserve_size_hints() {
        use futures::{executor::block_on, stream, Stream, StreamExt};

        let mut exact = ProgressBar::hidden().wrap_stream(stream::iter(0..5));
        assert_eq!(exact.size_hint(), (5, Some(5)));
        assert_eq!(block_on(exact.next()), Some(0));
        assert_eq!(exact.size_hint(), (4, Some(4)));

        let filtered = stream::iter(0..5).filter(|n| std::future::ready(n % 2 == 0));
        let hint = filtered.size_hint();
        assert_eq!(
            ProgressBar::hidden().wrap_stream(filtered).size_hint(),
            hint
        );
    }

    #[cfg(feature = "futures")]
    #[test]
    fn wrapped_streams_preserve_fused_state() {
        use futures::{
            executor::block_on,
            stream::{self, FusedStream},
            StreamExt,
        };

        let pb = ProgressBar::hidden();
        let mut items = pb.wrap_stream(stream::iter([1]).fuse());
        pb.finish();
        assert!(!items.is_terminated());
        assert_eq!(block_on(items.next()), Some(1));
        assert!(!items.is_terminated());
        assert_eq!(block_on(items.next()), None);
        pb.reset();
        assert!(items.is_terminated());
    }

    #[cfg(feature = "futures")]
    #[test]
    fn wrapped_streams_respect_explicit_finish() {
        use futures::{executor::block_on, stream, StreamExt};

        let pb =
            ProgressBar::hidden().with_finish(crate::ProgressFinish::WithMessage("done".into()));
        pb.set_length(3);
        let mut items = pb.wrap_stream(stream::iter([1]));
        assert_eq!(block_on(items.next()), Some(1));
        pb.abandon_with_message("cancelled");
        assert_eq!(block_on(items.next()), None);
        assert_eq!(pb.position(), 1);
        assert_eq!(pb.message(), "cancelled");

        pb.reset();
        let mut empty = pb.wrap_stream(stream::empty::<u8>());
        assert_eq!(block_on(empty.next()), None);
        assert!(pb.is_finished());
        assert_eq!(pb.message(), "done");
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn wrapped_async_writer_forwards_vectored_writes_and_counts_only_written_bytes() {
        use std::io::{self, IoSlice};
        use std::pin::Pin;
        use std::task::{Context, Poll, Waker};
        use tokio::io::AsyncWrite;

        #[derive(Default)]
        struct VectoredWriter {
            calls: u8,
        }

        impl AsyncWrite for VectoredWriter {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Poll::Ready(Ok(buf.len()))
            }

            fn is_write_vectored(&self) -> bool {
                true
            }

            fn poll_write_vectored(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                bufs: &[IoSlice<'_>],
            ) -> Poll<io::Result<usize>> {
                self.calls += 1;
                match self.calls {
                    1 => Poll::Pending,
                    2 => Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
                    _ => {
                        assert_eq!(&*bufs[0], b"ab");
                        assert_eq!(&*bufs[1], b"cde");
                        // Report a partial write spanning both buffers.
                        Poll::Ready(Ok(4))
                    }
                }
            }

            fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let pb = ProgressBar::hidden();
        let mut writer = pb.wrap_async_write(VectoredWriter::default());
        let mut cx = Context::from_waker(Waker::noop());
        let bufs = [IoSlice::new(b"ab"), IoSlice::new(b"cde")];
        assert!(writer.is_write_vectored());
        assert!(Pin::new(&mut writer)
            .poll_write_vectored(&mut cx, &bufs)
            .is_pending());
        assert_eq!(pb.position(), 0);
        assert!(matches!(
            Pin::new(&mut writer).poll_write_vectored(&mut cx, &bufs),
            Poll::Ready(Err(err)) if err.kind() == io::ErrorKind::BrokenPipe
        ));
        assert_eq!(pb.position(), 0);
        assert!(matches!(
            Pin::new(&mut writer).poll_write_vectored(&mut cx, &bufs),
            Poll::Ready(Ok(4))
        ));
        assert_eq!(pb.position(), 4);
    }

    #[test]
    fn it_can_wrap_an_iterator() {
        let v = [1, 2, 3];
        let wrap = |it: ProgressBarIter<_>| {
            assert_eq!(it.map(|x| x * 2).collect::<Vec<_>>(), vec![2, 4, 6]);
        };

        wrap(v.iter().progress());
        wrap(v.iter().progress_count(3));
        wrap({
            let pb = ProgressBar::new(v.len() as u64);
            v.iter().progress_with(pb)
        });
        wrap({
            let style = ProgressStyle::default_bar()
                .template("{wide_bar:.red} {percent}/100%")
                .unwrap();
            v.iter().progress_with_style(style)
        });
    }

    #[test]
    fn read_exact_counts_bytes_before_unexpected_eof() {
        use std::fs::File;
        use std::io::{ErrorKind, Read, Seek};
        use std::path::Path;

        let file = File::open(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")).unwrap();
        let len = file.metadata().unwrap().len();
        let progress = ProgressBar::hidden();
        let mut reader = progress.wrap_read(file);
        let error = reader
            .read_exact(&mut vec![0; len as usize + 1])
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
        assert_eq!(reader.stream_position().unwrap(), len);
        assert_eq!(progress.position(), len);
    }

    #[test]
    fn read_exact_counts_bytes_before_read_error() {
        use std::io::{self, Cursor, ErrorKind, Read};

        struct Fails;
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(ErrorKind::PermissionDenied, "read failed"))
            }
        }
        let progress = ProgressBar::hidden();
        let mut reader = progress.wrap_read(Cursor::new(b"ab").chain(Fails));
        let error = reader.read_exact(&mut [0; 4]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "read failed");
        assert_eq!(reader.it.get_ref().0.position(), 2);
        assert_eq!(progress.position(), 2);
    }

    #[test]
    fn read_exact_retries_interrupted_and_accepts_empty_buffers() {
        use std::io::{self, ErrorKind, Read};

        struct InterruptedOnce {
            bytes: &'static [u8],
            interrupted: bool,
        }
        impl Read for InterruptedOnce {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(ErrorKind::Interrupted.into());
                }
                self.bytes.read(buf)
            }
        }
        let progress = ProgressBar::hidden();
        let mut reader = progress.wrap_read(InterruptedOnce {
            bytes: b"abcdef",
            interrupted: false,
        });
        reader.read_exact(&mut []).unwrap();
        assert!(!reader.it.interrupted);
        assert_eq!(progress.position(), 0);
        let mut buf = [0; 3];
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"abc");
        assert_eq!(progress.position(), 3);
        reader.read_exact(&mut []).unwrap();
        assert_eq!(progress.position(), 3);
        reader.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"def");
        assert_eq!(progress.position(), 6);
    }

    #[test]
    fn test_max_ring_buf() {
        use crate::iter::MaxRingBuf;
        let mut max = MaxRingBuf::<10>::default();
        max.update(100);
        assert_eq!(max.max(), 100);
        for i in 0..10 {
            max.update(99 - i);
        }
        assert_eq!(max.max(), 99);
    }
}
