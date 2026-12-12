use std::sync::Arc;

use gelyan_api::{AppState, AppStateConfig};
use gelyan_core::{ConfigService, MasterKey};
use gelyan_ext::{GelyanBuilder, ShippingCarrier, ShippingRateQuote, ShippingRateRequest};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{GelyanError, Money};
use rust_decimal::Decimal;
use sqlx::PgPool;

struct TestShipping;

#[async_trait::async_trait]
impl ShippingCarrier for TestShipping {
    fn code(&self) -> &'static str {
        "test_shipping"
    }
    fn title(&self) -> &'static str {
        "Test shipping"
    }

    async fn quote_rates(
        &self,
        request: &ShippingRateRequest,
    ) -> Result<Vec<ShippingRateQuote>, GelyanError> {
        Ok(vec![ShippingRateQuote {
            carrier_code: self.code().to_owned(),
            method_code: "standard".to_owned(),
            carrier_title: self.title().to_owned(),
            method_title: "Standard".to_owned(),
            description: None,
            amount: Money::new(Decimal::ZERO, request.currency),
            price_tax_included: true,
            estimated_days_min: None,
            estimated_days_max: None,
        }])
    }
}

pub fn checkout_state(pool: PgPool) -> AppState {
    let registry = Arc::new(
        GelyanBuilder::new()
            .register_payment_provider(Arc::new(BankTransferProvider::demo()))
            .register_shipping_carrier(Arc::new(TestShipping))
            .build()
            .expect("registry"),
    );
    let config = Arc::new(ConfigService::from_registry(
        pool.clone(),
        MasterKey::generate(),
        &registry,
    ));
    AppState::new(
        pool,
        registry,
        config,
        AppStateConfig {
            demo_mode: true,
            terms_version: Some("v1.0-fr".to_owned()),
            ..AppStateConfig::default()
        },
    )
}
