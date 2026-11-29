#![cfg(feature = "macros")]

use std::time::Duration;

use theta::prelude::RootContext;
use theta_peer::{Adder, Num};

mod theta_peer;

fn rt() -> RootContext {
    RootContext::init_local()
}

#[tokio::test]
async fn row01_local_single_ask() {
    let ctx = rt();
    let actor = ctx.spawn(Adder { delta: 7 });
    let Num { value: out } = actor
        .send(Num { value: 0 })
        .timeout(Duration::from_secs(2))
        .await
        .expect("ask");

    assert_eq!(out, 7);
}

#[tokio::test]
async fn row03_local_two_hop_forward() {
    let ctx = rt();
    let first = ctx.spawn(Adder { delta: 1 });
    let second = ctx.spawn(Adder { delta: 2 });
    let Num { value: out } = first
        .send(Num { value: 0 })
        .forward(second)
        .timeout(Duration::from_secs(2))
        .await
        .expect("forward");

    assert_eq!(out, 1 + 2);
}

#[tokio::test]
async fn row08_local_three_hop_forward() {
    let ctx = rt();
    let first = ctx.spawn(Adder { delta: 1 });
    let second = ctx.spawn(Adder { delta: 2 });
    let third = ctx.spawn(Adder { delta: 3 });
    let Num { value: out } = first
        .send(Num { value: 0 })
        .forward((second, third))
        .timeout(Duration::from_secs(2))
        .await
        .expect("forward");

    assert_eq!(out, 1 + 2 + 3);
}

#[tokio::test]
async fn row03_local_two_hop_forget() {
    let ctx = rt();
    let first = ctx.spawn(Adder { delta: 1 });
    let second = ctx.spawn(Adder { delta: 2 });

    first
        .send(Num { value: 0 })
        .forward(second)
        .forget()
        .expect("forget");
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[tokio::test]
async fn row08_local_three_hop_no_timeout() {
    let ctx = rt();
    let first = ctx.spawn(Adder { delta: 10 });
    let second = ctx.spawn(Adder { delta: 20 });
    let third = ctx.spawn(Adder { delta: 30 });
    let Num { value: out } = first
        .send(Num { value: 100 })
        .forward((second, third))
        .no_timeout()
        .await
        .expect("forward");

    assert_eq!(out, 100 + 10 + 20 + 30);
}
