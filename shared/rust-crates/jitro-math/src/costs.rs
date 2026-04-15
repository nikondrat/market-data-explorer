//! Единый слой издержек для live и бэктеста (комиссия, налог).

use rust_decimal::prelude::*;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};

/// Параметры издержек для бэктеста: разная комиссия по типу инструмента (фьючерсы/акции),
/// тариф брокера задаётся через значения rate. Налог — с прибыли после комиссий.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BacktestCosts {
    /// Комиссия за сделку по фьючерсам (доля оборота, e.g. 0.00004 = 0.004% тариф Трейдер Тинькофф).
    pub commission_rate_future: Decimal,
    /// Комиссия за сделку по акциям (доля оборота, e.g. 0.0005 = 0.05%).
    pub commission_rate_stock: Decimal,
    /// Ставка налога на прибыль (e.g. 0.13 для РФ).
    pub tax_rate: Decimal,
    /// Доп. проскальзывание в bps к цене исполнения (0 = не применять). Учитывается на входе и на выходе.
    pub slippage_bps: Decimal,
}

impl Default for BacktestCosts {
    fn default() -> Self {
        Self {
            commission_rate_future: dec!(0.00004),
            commission_rate_stock: dec!(0.0005),
            tax_rate: dec!(0.13),
            slippage_bps: dec!(2),
        }
    }
}

impl BacktestCosts {
    /// Комиссия за одну сторону (вход или выход). Круг = 2× (вход + выход).
    pub fn commission_rate(&self, is_future: bool) -> Decimal {
        if is_future {
            self.commission_rate_future
        } else {
            self.commission_rate_stock
        }
    }

    /// Считает комиссию, налог и net PnL по одной сделке (round). Все суммы в Decimal.
    pub fn compute_trade_costs(
        &self,
        entry_price: Decimal,
        exit_price: Decimal,
        qty: Decimal,
        is_future: bool,
        is_long: bool,
    ) -> (Decimal, Decimal, Decimal, Decimal) {
        let gross_pnl = if is_long {
            (exit_price - entry_price) * qty
        } else {
            (entry_price - exit_price) * qty
        };
        let rate = self.commission_rate(is_future);
        let notional_entry = entry_price * qty;
        let notional_exit = exit_price * qty;
        let commission_entry = notional_entry * rate;
        let commission_exit = notional_exit * rate;
        let commission = commission_entry + commission_exit;
        let taxable = (gross_pnl - commission).max(dec!(0));
        let tax = self.tax_rate * taxable;
        let net_pnl = gross_pnl - commission - tax;
        (gross_pnl, commission, tax, net_pnl)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backtest_costs_future_profit() {
        let costs = BacktestCosts::default();
        let entry = dec!(100);
        let exit = dec!(101);
        let qty = dec!(10);
        let (gross, commission, tax, net) = costs.compute_trade_costs(entry, exit, qty, true, true);
        assert_eq!(gross, dec!(10));
        assert_eq!(commission, dec!(0.0804));
        let taxable = dec!(10) - dec!(0.0804);
        assert_eq!(tax, taxable * dec!(0.13));
        assert_eq!(net, gross - commission - tax);
    }

    #[test]
    fn backtest_costs_stock_loss_no_tax() {
        let costs = BacktestCosts::default();
        let entry = dec!(200);
        let exit = dec!(198);
        let qty = dec!(5);
        let (gross, commission, tax, net) = costs.compute_trade_costs(entry, exit, qty, false, true);
        assert_eq!(gross, dec!(-10));
        assert!(commission > dec!(0));
        assert_eq!(tax, dec!(0));
        assert_eq!(net, gross - commission);
    }
}
