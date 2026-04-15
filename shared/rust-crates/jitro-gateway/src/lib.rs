use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use futures_util::Stream;
use std::pin::Pin;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tick {
    pub ticker: String,
    pub timestamp: DateTime<Utc>,
    pub sequence: Option<u64>,
    pub bid: Decimal,
    pub ask: Decimal,
    pub bid_size: Decimal,
    pub ask_size: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trade {
    pub ticker: String,
    pub timestamp: DateTime<Utc>,
    pub sequence: Option<u64>,
    pub price: Decimal,
    pub size: Decimal,
    pub side: i8, // 1 for buy, -1 for sell, 0 for unknown
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderBook {
    pub ticker: String,
    pub timestamp: DateTime<Utc>,
    pub sequence: Option<u64>,
    pub bids: BTreeMap<Decimal, Decimal>, // Price -> Size
    pub asks: BTreeMap<Decimal, Decimal>, // Price -> Size
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MarketData {
    Tick(Tick),
    Trade(Trade),
    OrderBook(OrderBook),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderType {
    Market,
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderSide {
    Buy,
    Sell,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderRequest {
    pub ticker: String,
    pub side: OrderSide,
    pub order_type: OrderType,
    pub price: Option<Decimal>,
    pub quantity: Decimal,
    pub client_order_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrderResponse {
    pub order_id: String,
    pub client_order_id: String,
    pub status: String,
    pub filled_quantity: Decimal,
    pub average_price: Option<Decimal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Position {
    pub ticker: String,
    /// Количество в единицах инструмента (контракты для фьючерсов, штуки для акций).
    pub quantity: Decimal,
    /// Размер лота (1 для акций, 10/100 и т.д. для фьючерсов).
    pub lot_size: Decimal,
    /// Количество лотов = quantity / lot_size.
    pub lots: Decimal,
    pub average_price: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Portfolio {
    pub account_id: String,
    pub positions: Vec<Position>,
    pub balance: Decimal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstrumentInfo {
    pub ticker: String,
    pub name: String,
    pub figi: String,
    pub instrument_type: String, // share, futures, bond, currency, etc.
    pub min_step: Decimal,
    pub lot_size: Decimal,
    pub currency: String,
    pub expiration_date: Option<DateTime<Utc>>,
    /// Available to trade via API (from broker).
    pub api_trade_available: bool,
    /// Sufficient liquidity per broker (Bond/Etf only; Share/Future have None).
    pub liquidity_flag: Option<bool>,
}

#[async_trait]
pub trait Exchange: Send + Sync {
    async fn subscribe_market_data(&self, tickers: Vec<String>) -> anyhow::Result<Pin<Box<dyn Stream<Item = MarketData> + Send + 'static>>>;
    async fn place_order(&self, order: OrderRequest) -> anyhow::Result<OrderResponse>;
    async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()>;
    async fn get_portfolio(&self) -> anyhow::Result<Portfolio>;
    async fn get_bonds(&self) -> anyhow::Result<Vec<Bond>>;
    async fn get_instruments(&self) -> anyhow::Result<Vec<InstrumentInfo>>;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bond {
    pub figi: String,
    pub ticker: String,
    pub name: String,
    pub sector: String,
    pub currency: String,
    pub nominal: Decimal,
    pub lot: i32,
    pub maturity_date: Option<DateTime<Utc>>,
    // ... other fields can be added as needed
}

mod dry_run;
pub use dry_run::{dry_run_from_env, trading_exchange, DryRunExchange};
