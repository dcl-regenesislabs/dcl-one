use sqlx::PgPool;

/// Drops an armed explicit COMMIT reply or the final ReadyForQuery of replay admission.
/// All SQL and row locks are real; only the acknowledgment transport is faulted.
#[allow(
    dead_code,
    reason = "integration modules select the fault modes they exercise"
)]
pub struct LostCommitProxy {
    pub pool: PgPool,
    armed: std::sync::Arc<std::sync::atomic::AtomicU8>,
    dropped_commits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    forwarded_replay_rows: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    release: std::sync::Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
}
#[allow(
    dead_code,
    reason = "integration modules select the fault modes they exercise"
)]
impl LostCommitProxy {
    pub async fn start(pool: &PgPool) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let options = pool.connect_options();
        let host = options.get_host().to_string();
        let port = options.get_port();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();
        let armed = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let fault = armed.clone();
        let dropped_commits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dropped = dropped_commits.clone();
        let forwarded_replay_rows = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let forwarded = forwarded_replay_rows.clone();
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let resume = release.clone();
        let task = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept(), if connections.len()<4 => {
                        let (client,_) = accepted.unwrap();
                        client.set_nodelay(true).unwrap();
                        let host=host.clone(); let fault=fault.clone(); let dropped=dropped.clone(); let forwarded=forwarded.clone(); let resume=resume.clone();
                        connections.spawn(async move {
                            let server=tokio::net::TcpStream::connect((host.as_str(),port)).await.unwrap();
                            server.set_nodelay(true).unwrap();
                            let (mut client_read,mut client_write)=client.into_split();
                            let (mut server_read,mut server_write)=server.into_split();
                            let upstream=tokio::io::copy(&mut client_read,&mut server_write);
                            let downstream=async {
                                let mut replay_result=false;
                                loop {
                                    let mut header=[0u8;5]; if server_read.read_exact(&mut header).await.is_err(){return;}
                                    let size=u32::from_be_bytes(header[1..5].try_into().unwrap()) as usize;
                                    assert!((4..=256*1024).contains(&size)); let mut body=vec![0;size-4];
                                    if server_read.read_exact(&mut body).await.is_err(){return;}
                                    if header[0]==b'T' {
                                        replay_result=body.windows(b"admit_internal_request_".len()).any(|bytes|bytes==b"admit_internal_request_");
                                    }
                                    let explicit_commit=header[0]==b'C' && body==b"COMMIT\0";
                                    let final_replay_ack=header[0]==b'Z' && body==b"I" && replay_result;
                                    if final_replay_ack && fault.compare_exchange(3,0,std::sync::atomic::Ordering::SeqCst,std::sync::atomic::Ordering::SeqCst).is_ok() {
                                        resume.notified().await;
                                    }
                                    let wanted=if explicit_commit {1} else if final_replay_ack {2} else {0};
                                    if wanted!=0 && fault.compare_exchange(wanted,0,std::sync::atomic::Ordering::SeqCst,std::sync::atomic::Ordering::SeqCst).is_ok(){
                                        dropped.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                                        return;
                                    }
                                    if header[0]==b'D' && replay_result {
                                        forwarded.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
                                    }
                                    if header[0]==b'Z' { replay_result=false; }
                                    // Forward a complete response frame without a header/body delay.
                                    let mut frame=Vec::with_capacity(header.len()+body.len());
                                    frame.extend_from_slice(&header);
                                    frame.extend_from_slice(&body);
                                    if client_write.write_all(&frame).await.is_err(){return;}
                                }
                            };
                            tokio::select! { _=upstream=>{}, _=downstream=>{} }
                        });
                    }
                    _=connections.join_next(), if !connections.is_empty()=>{}
                }
            }
        });
        let redirected = options
            .as_ref()
            .clone()
            .host("127.0.0.1")
            .port(proxy_port)
            .ssl_mode(sqlx::postgres::PgSslMode::Disable);
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_with(redirected)
            .await
            .unwrap();
        Self {
            pool,
            armed,
            dropped_commits,
            forwarded_replay_rows,
            release,
            task,
        }
    }
    pub fn stall_next_replay_ack(&self) {
        self.armed.store(3, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn release_replay_ack(&self) {
        self.release.notify_one();
    }
    pub fn dropped_commits(&self) -> usize {
        self.dropped_commits
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn lose_next_replay_ack(&self) {
        self.armed.store(2, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn forwarded_replay_rows(&self) -> usize {
        self.forwarded_replay_rows
            .load(std::sync::atomic::Ordering::SeqCst)
    }
    pub fn lose_next_commit(&self) {
        self.armed.store(1, std::sync::atomic::Ordering::SeqCst);
    }
}
impl Drop for LostCommitProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}
