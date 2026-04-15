//! Единая точка блокировки торговых вызовов при paper-режиме.
//!
//! Все заявки и отмены должны идти через [`trading_exchange`]: при `dry_run == true`
//! [`DryRunExchange`] не вызывает брокера для `place_order` / `cancel_order`.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use futures_util::Stream;
use rust_decimal::Decimal;

use crate::{
    Bond, Exchange, InstrumentInfo, MarketData, OrderRequest, OrderResponse, Portfolio,
};

static DRY_ORDER_SEQ: AtomicU64 = AtomicU64::new(1);

/// Читает `JITRO_DRY_RUN`. Если переменная не задана — по умолчанию **true** (безопасно).
///
/// Распознаётся: `1`, `true`, `yes`, `on` → dry run; `0`, `false`, `no`, `off` → live.
/// Неизвестные непустые значения трактуются как dry run и логируются.
pub fn dry_run_from_env() -> bool {
    match std::env::var("JITRO_DRY_RUN") {
        Ok(v) => {
            let v = v.trim().to_lowercase();
            if v.is_empty() {
                return true;
            }
            match v.as_str() {
                "0" | "false" | "no" | "off" => false,
                "1" | "true" | "yes" | "on" => true,
                _ => {
                    tracing::warn!(
                        "JITRO_DRY_RUN={:?}: unrecognized value, defaulting to DRY RUN (safe)",
                        v
                    );
                    true
                }
            }
        }
        Err(_) => true,
    }
}

/// Оборачивает биржу в [`DryRunExchange`] при `dry_run == true`, иначе возвращает тот же `Arc`.
pub fn trading_exchange(inner: Arc<dyn Exchange>, dry_run: bool) -> Arc<dyn Exchange> {
    if dry_run {
        Arc::new(DryRunExchange::new(inner))
    } else {
        inner
    }
}

/// Прокси над реальной биржей: стримы и портфель — как у брокера; заявки не уходят наружу.
pub struct DryRunExchange {
    inner: Arc<dyn Exchange>,
}

impl DryRunExchange {
    pub fn new(inner: Arc<dyn Exchange>) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl Exchange for DryRunExchange {
    async fn subscribe_market_data(
        &self,
        tickers: Vec<String>,
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = MarketData> + Send + 'static>>> {
        self.inner.subscribe_market_data(tickers).await
    }

    async fn place_order(&self, order: OrderRequest) -> anyhow::Result<OrderResponse> {
        let seq = DRY_ORDER_SEQ.fetch_add(1, Ordering::Relaxed);
        tracing::info!(
            target: "jitro.trading",
            ticker = %order.ticker,
            side = ?order.side,
            order_type = ?order.order_type,
            price = ?order.price,
            quantity = %order.quantity,
            "DRY_RUN place_order (broker not called)"
        );
        Ok(OrderResponse {
            order_id: format!("dry-{seq}"),
            client_order_id: order.client_order_id.clone(),
            status: "dry_run".to_string(),
            filled_quantity: Decimal::ZERO,
            average_price: order.price,
        })
    }

    async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()> {
        tracing::info!(
            target: "jitro.trading",
            order_id = %order_id,
            "DRY_RUN cancel_order (broker not called)"
        );
        Ok(())
    }

    async fn get_portfolio(&self) -> anyhow::Result<Portfolio> {
        self.inner.get_portfolio().await
    }

    async fn get_bonds(&self) -> anyhow::Result<Vec<Bond>> {
        self.inner.get_bonds().await
    }

    async fn get_instruments(&self) -> anyhow::Result<Vec<InstrumentInfo>> {
        self.inner.get_instruments().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_from_env_parsing() {
        std::env::remove_var("JITRO_DRY_RUN");
        assert!(dry_run_from_env());
        std::env::set_var("JITRO_DRY_RUN", "off");
        assert!(!dry_run_from_env());
        std::env::set_var("JITRO_DRY_RUN", "true");
        assert!(dry_run_from_env());
        std::env::remove_var("JITRO_DRY_RUN");
    }
}
