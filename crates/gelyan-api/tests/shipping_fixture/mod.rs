use std::sync::Arc;

use gelyan_api::{AppState, AppStateConfig};
use gelyan_core::{ConfigService, MasterKey};
use gelyan_ext::{GelyanBuilder, ShippingCarrier, ShippingRateQuote, ShippingRateRequest};
use gelyan_payment_bank_transfer::BankTransferProvider;
use gelyan_types::{GelyanError, Money};
use rust_decimal::Decimal;
use sqlx::PgPool;

pub struct TestShipping;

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
            is_pickup_point: false,
            pickup_countries: Vec::new(),
        }])
    }
}

#[allow(dead_code)]
pub fn checkout_state(pool: PgPool) -> AppState {
    checkout_state_with(pool, None)
}

/// Same, with a private media storage (sealed Factur-X documents).
#[allow(dead_code)]
pub fn checkout_state_with(
    pool: PgPool,
    media: Option<Arc<dyn gelyan_ext::MediaStorage>>,
) -> AppState {
    let mut builder = GelyanBuilder::new()
        .register_payment_provider(Arc::new(BankTransferProvider::demo()))
        .register_shipping_carrier(Arc::new(TestShipping));
    if let Some(media) = media {
        builder = builder.with_media_storage(media);
    }
    let registry = Arc::new(builder.build().expect("registry"));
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
