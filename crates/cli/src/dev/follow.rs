//! Does something again after each change of what it reads. It knows nothing of a VM.
use kermanich_proto::Fault;
use std::time::Duration;

/// Often enough that nobody waits, and seldom enough that nobody hears the fan.
const EVERY: Duration = Duration::from_millis(400);

/// `read` gives what matters. An editor writes in several steps, so something new counts only when it was read
/// twice. Ends when `act` says so.
pub async fn follow<T: PartialEq>(
    mut last: Option<T>,
    mut read: impl FnMut() -> Result<T, Fault>,
    mut act: impl AsyncFnMut(Result<&T, &Fault>) -> bool,
) {
    let mut seen: Option<T> = None;
    let mut broken = String::new();
    loop {
        match read() {
            Ok(new) => {
                broken.clear();
                if last.as_ref() == Some(&new) {
                    seen = None;
                } else if seen.as_ref() == Some(&new) {
                    if !act(Ok(&new)).await {
                        return;
                    }
                    (last, seen) = (Some(new), None);
                } else {
                    seen = Some(new);
                }
            }
            // Once, and not at every look.
            Err(f) if f.text != broken => {
                broken = f.text.clone();
                if !act(Err(&f)).await {
                    return;
                }
            }
            Err(_) => {}
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(start_paused = true)]
    async fn only_what_stays_counts() {
        let bad = || Err(Fault::new("Files", "gone"));
        let all = [Ok(1), Ok(1), Ok(2), Ok(3), Ok(3), bad(), bad(), Ok(3), Ok(1), Ok(1), Ok(9), Ok(9)];
        let (mut all, mut did) = (all.into_iter(), vec![]);
        follow(
            Some(1),
            || all.next().unwrap(),
            async |r| {
                did.push(r.copied().map_err(|f| f.text.clone()));
                r != Ok(&9)
            },
        )
        .await;
        assert_eq!(did, [Ok(3), Err("gone".into()), Ok(1), Ok(9)]);
    }
}
