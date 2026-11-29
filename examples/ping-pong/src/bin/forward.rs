use std::str::FromStr;
use std::time::Duration;

use iroh::{Endpoint, PublicKey, dns::DnsResolver, endpoint::presets};
use serde::{Deserialize, Serialize};
use theta::prelude::{Actor, ActorArgs, ActorRef, RootContext, actor};
use tracing::{error, info};
use tracing_subscriber::fmt::time::ChronoLocal;
use url::Url;

const FORWARD_PING_PONG_UUID: uuid::Uuid = uuid::uuid!("a1b2c3d4-5e6f-7890-1234-567890abcdef");

#[derive(Debug, Clone, ActorArgs)]
pub struct ForwardPingPong;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ping {
    pub source: PublicKey,
    pub target: ActorRef<ForwardPingPong>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pong {}

#[actor(FORWARD_PING_PONG_UUID)]
impl Actor for ForwardPingPong {
    const _: () = async |msg: Ping| -> Pong {
        info!(
            "received forwarded ping from {}, waiting 0.75 seconds...",
            msg.source
        );

        tokio::time::sleep(Duration::from_millis(750)).await;

        info!("sending pong back to {}", msg.source);

        Pong {}
    };

    const _: () = async |Pong {}| {
        info!("received pong, nothing to do...");
    };
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter("info,theta=trace")
        .with_timer(ChronoLocal::new("%Y-%m-%d %H:%M:%S%.3f %Z".into()))
        .init();
    tracing_log::LogTracer::init().ok();

    info!("initializing RootContext...");

    let dns = DnsResolver::with_nameserver("8.8.8.8:53".parse().unwrap());
    let endpoint = Endpoint::builder(presets::N0)
        .alpns(vec![b"theta".to_vec()])
        .dns_resolver(dns)
        .bind()
        .await?;
    let ctx = RootContext::init(endpoint);
    let public_key = ctx.public_key();

    info!("rootContext initialized with public key: {public_key}");

    info!("spawning ForwardPingPong actor...");

    let forward_ping_pong = ctx.spawn(ForwardPingPong);

    info!("binding ForwardPingPong actor to 'ping-pong' name...");

    let _ = ctx.bind("ping-pong", forward_ping_pong.clone());

    info!("please enter the public key of the other peer:");

    let other_public_key = tokio::task::spawn_blocking(|| {
        let mut input = String::new();

        loop {
            std::io::stdin()
                .read_line(&mut input)
                .expect("failed to read stdin");

            let trimmed = input.trim();

            if trimmed.is_empty() {
                error!("public key cannot be empty. Please try again.");

                input.clear();

                continue;
            }

            match PublicKey::from_str(trimmed) {
                Err(e) => {
                    error!("invalid public key format: {e}");

                    input.clear();
                }
                Ok(public_key) => break public_key,
            }
        }
    })
    .await?;
    let forward_ping_pong_url = Url::parse(&format!("iroh://ping-pong@{other_public_key}"))?;

    let other_forward_ping_pong = match ActorRef::<ForwardPingPong>::lookup(&forward_ping_pong_url)
        .await
    {
        Err(e) => {
            error!(
                "failed to find ForwardPingPong actor at URL: {forward_ping_pong_url}. Error: {e}"
            );

            return Ok(());
        }
        Ok(actor) => actor,
    };

    info!("starting forward ping cycle every 2 seconds. Press Ctrl-C to stop.");

    let mut interval = tokio::time::interval(Duration::from_secs(2));

    loop {
        interval.tick().await;

        let ping = Ping {
            source: public_key,
            target: forward_ping_pong.clone(),
        };

        info!(
            "forwarding ping to {} with self as target",
            other_forward_ping_pong.id()
        );

        if let Err(err) = other_forward_ping_pong
            .send(ping)
            .forward(forward_ping_pong.clone())
            .forget()
        {
            error!(msg = ? err.0, % err, "failed to forward ping");
        }
    }
}
