use std::future::Future;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tracing::{error, warn};

pub fn spawn_supervised<F, Fut>(name: String, max_per_minute: u32, mut make_future: F) -> JoinHandle<()>
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let mut window: Vec<Instant> = Vec::new();
        loop {
            let fut = make_future();
            let result = tokio::spawn(fut).await;
            match result {
                Ok(_)  => break,
                Err(e) => warn!("supervised task '{name}' exited unexpectedly: {e}"),
            }
            let now = Instant::now();
            window.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
            window.push(now);
            if window.len() as u32 > max_per_minute {
                error!("supervised task '{name}' exceeded {max_per_minute}/min restart rate; giving up");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
}
