use rayon::iter::plumbing::{Consumer, Folder, Producer, ProducerCallback, UnindexedConsumer};
use rayon::iter::{IndexedParallelIterator, ParallelIterator};

use crate::{iter::SeekMax, ProgressBar, ProgressBarIter};

/// Wraps a Rayon parallel iterator.
///
/// See [`ProgressIterator`](trait.ProgressIterator.html) for method
/// documentation.
#[cfg_attr(docsrs, doc(cfg(feature = "rayon")))]
pub trait ParallelProgressIterator
where
    Self: Sized + ParallelIterator,
{
    /// Wrap an iterator with a custom progress bar.
    ///
    /// Parallel iteration does not finish the bar. If you keep a clone, finish
    /// it explicitly or let the last handle drop to run the configured finish.
    fn progress_with(self, progress: ProgressBar) -> ProgressBarIter<Self>;

    /// Wrap an iterator with an explicit element count.
    fn progress_count(self, len: u64) -> ProgressBarIter<Self> {
        self.progress_with(ProgressBar::new(len))
    }

    fn progress(self) -> ProgressBarIter<Self>
    where
        Self: IndexedParallelIterator,
    {
        let len = u64::try_from(self.len()).unwrap();
        self.progress_count(len)
    }

    /// Wrap an iterator with a progress bar and style it.
    fn progress_with_style(self, style: crate::ProgressStyle) -> ProgressBarIter<Self>
    where
        Self: IndexedParallelIterator,
    {
        let len = u64::try_from(self.len()).unwrap();
        let bar = ProgressBar::new(len).with_style(style);
        self.progress_with(bar)
    }
}

impl<S: Send, T: ParallelIterator<Item = S>> ParallelProgressIterator for T {
    fn progress_with(self, progress: ProgressBar) -> ProgressBarIter<Self> {
        ProgressBarIter {
            it: self,
            progress,
            seek_max: SeekMax::default(),
        }
    }
}

impl<S: Send, T: IndexedParallelIterator<Item = S>> IndexedParallelIterator for ProgressBarIter<T> {
    fn len(&self) -> usize {
        self.it.len()
    }

    fn drive<C: Consumer<Self::Item>>(self, consumer: C) -> <C as Consumer<Self::Item>>::Result {
        let consumer = ProgressConsumer::new(consumer, self.progress);
        self.it.drive(consumer)
    }

    fn with_producer<CB: ProducerCallback<Self::Item>>(
        self,
        callback: CB,
    ) -> <CB as ProducerCallback<Self::Item>>::Output {
        return self.it.with_producer(Callback {
            callback,
            progress: self.progress,
        });

        struct Callback<CB> {
            callback: CB,
            progress: ProgressBar,
        }

        impl<T, CB: ProducerCallback<T>> ProducerCallback<T> for Callback<CB> {
            type Output = CB::Output;

            fn callback<P>(self, base: P) -> CB::Output
            where
                P: Producer<Item = T>,
            {
                let producer = ProgressProducer {
                    base,
                    progress: self.progress,
                };
                self.callback.callback(producer)
            }
        }
    }
}

struct ProgressProducer<T> {
    base: T,
    progress: ProgressBar,
}

impl<T, P: Producer<Item = T>> Producer for ProgressProducer<P> {
    type Item = T;
    type IntoIter = ProgressProducerIter<P::IntoIter>;

    fn into_iter(self) -> Self::IntoIter {
        ProgressProducerIter {
            base: self.base.into_iter(),
            progress: self.progress,
        }
    }

    fn min_len(&self) -> usize {
        self.base.min_len()
    }

    fn max_len(&self) -> usize {
        self.base.max_len()
    }

    fn split_at(self, index: usize) -> (Self, Self) {
        let (left, right) = self.base.split_at(index);
        (
            ProgressProducer {
                base: left,
                progress: self.progress.clone(),
            },
            ProgressProducer {
                base: right,
                progress: self.progress,
            },
        )
    }
}

// A producer may be only one fragment of a parallel iterator. Count its items
// without finishing the shared progress bar when that fragment is exhausted.
struct ProgressProducerIter<I> {
    base: I,
    progress: ProgressBar,
}

impl<I: Iterator> Iterator for ProgressProducerIter<I> {
    type Item = I::Item;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.base.next();
        if item.is_some() {
            self.progress.inc(1);
        }
        item
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.base.size_hint()
    }
}

impl<I: DoubleEndedIterator> DoubleEndedIterator for ProgressProducerIter<I> {
    fn next_back(&mut self) -> Option<Self::Item> {
        let item = self.base.next_back();
        if item.is_some() {
            self.progress.inc(1);
        }
        item
    }
}

impl<I: ExactSizeIterator> ExactSizeIterator for ProgressProducerIter<I> {
    fn len(&self) -> usize {
        self.base.len()
    }
}

struct ProgressConsumer<C> {
    base: C,
    progress: ProgressBar,
}

impl<C> ProgressConsumer<C> {
    fn new(base: C, progress: ProgressBar) -> Self {
        ProgressConsumer { base, progress }
    }
}

impl<T, C: Consumer<T>> Consumer<T> for ProgressConsumer<C> {
    type Folder = ProgressFolder<C::Folder>;
    type Reducer = C::Reducer;
    type Result = C::Result;

    fn split_at(self, index: usize) -> (Self, Self, Self::Reducer) {
        let (left, right, reducer) = self.base.split_at(index);
        (
            ProgressConsumer::new(left, self.progress.clone()),
            ProgressConsumer::new(right, self.progress),
            reducer,
        )
    }

    fn into_folder(self) -> Self::Folder {
        ProgressFolder {
            base: self.base.into_folder(),
            progress: self.progress,
        }
    }

    fn full(&self) -> bool {
        self.base.full()
    }
}

impl<T, C: UnindexedConsumer<T>> UnindexedConsumer<T> for ProgressConsumer<C> {
    fn split_off_left(&self) -> Self {
        ProgressConsumer::new(self.base.split_off_left(), self.progress.clone())
    }

    fn to_reducer(&self) -> Self::Reducer {
        self.base.to_reducer()
    }
}

struct ProgressFolder<C> {
    base: C,
    progress: ProgressBar,
}

impl<T, C: Folder<T>> Folder<T> for ProgressFolder<C> {
    type Result = C::Result;

    fn consume(self, item: T) -> Self {
        self.progress.inc(1);
        ProgressFolder {
            base: self.base.consume(item),
            progress: self.progress,
        }
    }

    fn complete(self) -> C::Result {
        self.base.complete()
    }

    fn full(&self) -> bool {
        self.base.full()
    }
}

impl<S: Send, T: ParallelIterator<Item = S>> ParallelIterator for ProgressBarIter<T> {
    type Item = S;

    fn drive_unindexed<C: UnindexedConsumer<Self::Item>>(self, consumer: C) -> C::Result {
        let consumer1 = ProgressConsumer::new(consumer, self.progress.clone());
        self.it.drive_unindexed(consumer1)
    }
}

#[cfg(test)]
mod test {
    use rayon::iter::plumbing::{Producer, ProducerCallback};
    use rayon::iter::{
        IndexedParallelIterator, IntoParallelIterator, IntoParallelRefIterator, ParallelIterator,
    };

    use crate::{
        ParallelProgressIterator, ProgressBar, ProgressBarIter, ProgressFinish, ProgressStyle,
    };

    struct CheckSplit {
        progress: ProgressBar,
        reverse: bool,
    }

    impl ProducerCallback<u32> for CheckSplit {
        type Output = ();

        fn callback<P: Producer<Item = u32>>(self, producer: P) {
            let (left, right) = producer.split_at(2);
            let mut left = left.into_iter();
            assert_eq!(left.len(), 2);
            assert_eq!(left.size_hint(), (2, Some(2)));
            let expected = if self.reverse { vec![1, 0] } else { vec![0, 1] };
            let actual = if self.reverse {
                left.by_ref().rev().collect::<Vec<_>>()
            } else {
                left.by_ref().collect::<Vec<_>>()
            };
            assert_eq!(actual, expected);
            assert_eq!(left.len(), 0);
            assert_eq!(self.progress.position(), 2);
            assert!(!self.progress.is_finished());
            assert_eq!(left.next(), None);
            assert_eq!(left.next_back(), None);
            assert_eq!(right.into_iter().collect::<Vec<_>>(), vec![2, 3]);
            assert_eq!(self.progress.position(), 4);
        }
    }

    fn check_split(reverse: bool) {
        let progress = ProgressBar::hidden().with_finish(ProgressFinish::AndLeave);
        progress.set_length(4);
        (0u32..4)
            .into_par_iter()
            .progress_with(progress.clone())
            .with_producer(CheckSplit { progress, reverse });
    }

    #[test]
    fn producer_split_does_not_finish_shared_bar() {
        check_split(false);
    }

    #[test]
    fn producer_split_reverse_does_not_finish_shared_bar() {
        check_split(true);
    }

    #[test]
    fn producer_empty_and_nested_splits_do_not_finish_shared_bar() {
        struct Check(ProgressBar);
        impl ProducerCallback<u32> for Check {
            type Output = ();

            fn callback<P: Producer<Item = u32>>(self, producer: P) {
                let (empty, rest) = producer.split_at(0);
                assert_eq!(empty.into_iter().count(), 0);
                assert_eq!(self.0.position(), 0);
                assert!(!self.0.is_finished());

                let (rest, empty) = rest.split_at(4);
                assert_eq!(empty.into_iter().rev().count(), 0);
                assert_eq!(self.0.position(), 0);
                let (first, tail) = rest.split_at(1);
                let (second, last) = tail.split_at(1);
                assert_eq!(second.into_iter().count(), 1);
                assert_eq!(self.0.position(), 1);
                assert!(!self.0.is_finished());
                assert_eq!(last.into_iter().count(), 2);
                assert_eq!(self.0.position(), 3);
                assert!(!self.0.is_finished());
                assert_eq!(first.into_iter().count(), 1);
                assert_eq!(self.0.position(), 4);
            }
        }
        let progress = ProgressBar::hidden().with_finish(ProgressFinish::AndLeave);
        progress.set_length(4);
        (0u32..4)
            .into_par_iter()
            .progress_with(progress.clone())
            .with_producer(Check(progress));
    }

    #[test]
    fn producer_dropped_fragment_does_not_finish_shared_bar() {
        struct Check(ProgressBar);
        impl ProducerCallback<u32> for Check {
            type Output = ();

            fn callback<P: Producer<Item = u32>>(self, producer: P) {
                let (left, right) = producer.split_at(2);
                let mut left = left.into_iter();
                assert_eq!(left.next(), Some(0));
                drop(left);
                assert_eq!(self.0.position(), 1);
                assert!(!self.0.is_finished());
                assert_eq!(right.into_iter().count(), 2);
                assert_eq!(self.0.position(), 3);
                assert!(!self.0.is_finished());
            }
        }
        let progress = ProgressBar::hidden().with_finish(ProgressFinish::AndLeave);
        progress.set_length(4);
        (0u32..4)
            .into_par_iter()
            .progress_with(progress.clone())
            .with_producer(Check(progress));
    }

    #[test]
    fn producer_preserves_explicit_abandon() {
        struct Check(ProgressBar);
        impl ProducerCallback<u32> for Check {
            type Output = ();

            fn callback<P: Producer<Item = u32>>(self, producer: P) {
                let (left, right) = producer.split_at(2);
                let mut left = left.into_iter();
                let mut right = right.into_iter();
                assert_eq!(left.next(), Some(0));
                assert_eq!(left.next(), Some(1));
                assert_eq!(right.next_back(), Some(3));
                assert_eq!(right.next_back(), Some(2));
                self.0.abandon_with_message("cancelled");
                assert_eq!(left.next(), None);
                assert_eq!(right.next_back(), None);
                assert_eq!(self.0.position(), 4);
                assert_eq!(self.0.message(), "cancelled");
                assert!(self.0.is_finished());
            }
        }
        let progress =
            ProgressBar::hidden().with_finish(ProgressFinish::WithMessage("done".into()));
        progress.set_length(4);
        (0u32..4)
            .into_par_iter()
            .progress_with(progress.clone())
            .with_producer(Check(progress));
    }

    #[test]
    fn producer_zip_counts_each_element_once() {
        let progress = ProgressBar::hidden().with_finish(ProgressFinish::AndLeave);
        progress.set_length(64);
        let actual: Vec<_> = (0u32..64)
            .into_par_iter()
            .progress_with(progress.clone())
            .zip(64u32..128)
            .collect();
        assert_eq!(actual, (0..64).zip(64..128).collect::<Vec<_>>());
        assert_eq!(progress.position(), 64);
    }

    #[test]
    fn it_can_wrap_a_parallel_iterator() {
        let v = vec![1, 2, 3];
        fn wrap<'a, T: ParallelIterator<Item = &'a i32>>(it: ProgressBarIter<T>) {
            assert_eq!(it.map(|x| x * 2).collect::<Vec<_>>(), vec![2, 4, 6]);
        }

        wrap(v.par_iter().progress_count(3));
        wrap({
            let pb = ProgressBar::new(v.len() as u64);
            v.par_iter().progress_with(pb)
        });

        wrap({
            let style = ProgressStyle::default_bar()
                .template("{wide_bar:.red} {percent}/100%")
                .unwrap();
            v.par_iter().progress_with_style(style)
        });
    }
}
