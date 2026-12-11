//! Joining sorted runs of reference keys, which both code indexes build one
//! run per decoding thread.

/// The keys of every run, each sorted already, in ascending order.
///
/// The output is cut at keys sampled from the runs into one bucket per core,
/// and each bucket is filled and sorted on its own thread.
#[must_use]
pub fn join(mut runs: Vec<Vec<u64>>) -> Vec<u64> {
   const SERIAL: usize = 1 << 16;
   const SAMPLES_PER_BUCKET: usize = 64;
   runs.retain(|run| !run.is_empty());
   if runs.len() <= 1 {
      return runs.pop().unwrap_or_default();
   }
   let total = runs.iter().map(Vec::len).sum::<usize>();
   let buckets = std::thread::available_parallelism().map_or(1, usize::from);
   if total < SERIAL || buckets == 1 {
      let mut out = runs.concat();
      out.sort_unstable();
      return out;
   }
   let step = (total / (buckets * SAMPLES_PER_BUCKET)).max(1);
   let mut sample = runs
      .iter()
      .flat_map(|run| run.iter().step_by(step).copied())
      .collect::<Vec<u64>>();
   sample.sort_unstable();
   let splits = (1..buckets)
      .map(|bucket| sample[bucket * sample.len() / buckets])
      .collect::<Vec<u64>>();
   // `cuts[run][bucket]..cuts[run][bucket + 1]` is the run's share of the
   // bucket.
   let cuts = runs
      .iter()
      .map(|run| {
         let mut cut = Vec::with_capacity(buckets + 1);
         cut.push(0);
         cut.extend(
            splits
               .iter()
               .map(|&split| run.partition_point(|&key| key < split)),
         );
         cut.push(run.len());
         cut
      })
      .collect::<Vec<Vec<usize>>>();

   let mut out = vec![0; total];
   std::thread::scope(|scope| {
      let mut rest = out.as_mut_slice();
      for bucket in 0..buckets {
         let len = cuts
            .iter()
            .map(|cut| cut[bucket + 1] - cut[bucket])
            .sum::<usize>();
         let (slot, tail) = std::mem::take(&mut rest).split_at_mut(len);
         rest = tail;
         let (runs, cuts) = (&runs, &cuts);
         scope.spawn(move || {
            let mut at = 0;
            for (run, cut) in runs.iter().zip(cuts) {
               let part = &run[cut[bucket]..cut[bucket + 1]];
               slot[at..at + part.len()].copy_from_slice(part);
               at += part.len();
            }
            slot.sort_unstable();
         });
      }
   });
   out
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn join_matches_concatenating_and_sorting() {
      let mut state = 0x2545_F491_4F6C_DD1D_u64;
      let mut key = |range: u64| {
         state ^= state << 13;
         state ^= state >> 7;
         state ^= state << 17;
         state % range
      };
      // Narrow key ranges repeat keys across runs and across bucket splits.
      for (runs, len, range) in [
         (18, 20_000, 1 << 40),
         (2, 300_000, 50),
         (5, 1, 9),
         (25, 9_000, 3),
      ] {
         let runs = (0..runs)
            .map(|run| {
               let mut keys = (0..len * (run % 3))
                  .map(|_| key(range))
                  .collect::<Vec<u64>>();
               keys.sort_unstable();
               keys
            })
            .collect::<Vec<Vec<u64>>>();
         let mut expected = runs.concat();
         expected.sort_unstable();
         assert_eq!(join(runs), expected);
      }
   }
}
