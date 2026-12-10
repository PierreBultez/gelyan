//! Original MiniJinja templates for the six P1.3 transactional message contracts.
//!
//! - one plain-text and one HTML variant per message (`templates/<id>.txt` / `.html`);
//! - MiniJinja auto-escapes every `{{ … }}` in `.html` templates (HTML is escaped, never raw);
//! - money amounts arrive as pre-formatted `*_display` strings from the backend and are
//!   rendered verbatim (never re-formatted in the template);
//! - links use the configured trusted storefront origin (`shop.origin`);
//! - no tracking pixel, no promotional content.

use gelyan_types::GelyanError;
use minijinja::Environment;

use super::outbox::EmailTemplateId;

/// Render variant of a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailTemplateVariant {
    Text,
    Html,
}

impl MailTemplateVariant {
    #[must_use]
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Text => "txt",
            Self::Html => "html",
        }
    }
}

/// All template base names (without extension), one per message contract.
pub const TEMPLATE_NAMES: [&str; 6] = [
    "order_confirmation",
    "invoice",
    "shipment_tracking",
    "guest_tracking_link",
    "password_reset",
    "withdrawal_acknowledgment",
];

macro_rules! template {
    ($name:literal) => {
        include_str!(concat!("templates/", $name))
    };
}

/// Compiled template environment (templates embedded at compile time).
pub struct MailTemplates {
    env: Environment<'static>,
}

impl Default for MailTemplates {
    fn default() -> Self {
        Self::new()
    }
}

impl MailTemplates {
    #[must_use]
    pub fn new() -> Self {
        let mut env = Environment::new();
        // Lenient undefined: a missing optional key renders empty instead of failing.
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Chainable);
        let sources: &[(&str, &str)] = &[
            (
                "order_confirmation.txt",
                template!("order_confirmation.txt"),
            ),
            (
                "order_confirmation.html",
                template!("order_confirmation.html"),
            ),
            ("invoice.txt", template!("invoice.txt")),
            ("invoice.html", template!("invoice.html")),
            ("shipment_tracking.txt", template!("shipment_tracking.txt")),
            (
                "shipment_tracking.html",
                template!("shipment_tracking.html"),
            ),
            (
                "guest_tracking_link.txt",
                template!("guest_tracking_link.txt"),
            ),
            (
                "guest_tracking_link.html",
                template!("guest_tracking_link.html"),
            ),
            ("password_reset.txt", template!("password_reset.txt")),
            ("password_reset.html", template!("password_reset.html")),
            (
                "withdrawal_acknowledgment.txt",
                template!("withdrawal_acknowledgment.txt"),
            ),
            (
                "withdrawal_acknowledgment.html",
                template!("withdrawal_acknowledgment.html"),
            ),
        ];
        for (name, source) in sources {
            // `.html` names are auto-escaped by minijinja's default callback.
            env.add_template_owned((*name).to_owned(), (*source).to_owned())
                .unwrap_or_else(|err| panic!("invalid embedded mail template {name}: {err}"));
        }
        Self { env }
    }

    /// Render one variant of one message contract with the given context.
    pub fn render(
        &self,
        template: EmailTemplateId,
        variant: MailTemplateVariant,
        ctx: &serde_json::Value,
    ) -> Result<String, GelyanError> {
        let name = format!("{}.{}", template.as_str(), variant.suffix());
        let tmpl = self
            .env
            .get_template(&name)
            .map_err(|err| GelyanError::Internal {
                message: format!("missing mail template {name}: {err}"),
            })?;
        tmpl.render(minijinja::Value::from(minijinja::value::Serde(ctx)))
            .map_err(|err| GelyanError::Internal {
                message: format!("mail template {name} render error: {err}"),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ctx() -> serde_json::Value {
        json!({
            "shop": { "name": "Kopang", "origin": "https://kopang.example", "sender_email": "no-reply@kopang.example" },
            "locale": "fr-FR",
            "order": {
                "number": "ORD-2026-000001",
                "created_at_display": "19 octobre 2026 à 17:26",
                "payment_status_code": "pending",
                "payment_status_label": "Virement bancaire en attente",
                "provider_code": "bank_transfer",
                "items": [ { "name": "Pull < géant >", "sku": "KP-PULL-01", "qty": "1", "unit_price_display": "59,00 €", "row_total_display": "59,00 €" } ],
                "subtotal_display": "59,00 €",
                "shipping_display": "4,90 €",
                "tax_display": "12,63 €",
                "discount_display": "0,00 €",
                "grand_total_display": "76,53 €",
                "amount_due_display": "76,53 €"
            },
            "buyer": { "first_name": "Léa", "last_name": "Martin", "email": "lea@example.invalid" },
            "contract": {
                "terms_version": "cgv-2026-12",
                "terms_accepted_at_display": "19 octobre 2026 à 17:25",
                "withdrawal_form_version": "modele-retractation-d221-5-v1",
                "contract_info_version": "informations-contrat-l221-13-v1"
            },
            "withdrawal": { "url": "https://kopang.example/retractation", "days": 14, "form_version": "modele-retractation-d221-5-v1" }
        })
    }

    fn settings() -> crate::mail::MailSettings {
        crate::mail::MailSettings {
            sender_name: "Kopang".to_owned(),
            sender_email: "no-reply@kopang.example".to_owned(),
            reply_to: None,
            locale: "fr-FR".to_owned(),
            transport: "capture".to_owned(),
            links_base_url: "http://127.0.0.1:4200".to_owned(),
            smtp: None,
            guest_tracking_email_enabled: false,
            password_reset_email_enabled: false,
        }
    }

    fn full_ctx(id: EmailTemplateId) -> serde_json::Value {
        let mut ctx = ctx();
        let extra = crate::mail::render::synthetic_context(id, &settings());
        if let (Some(a), Some(b)) = (ctx.as_object_mut(), extra.as_object()) {
            for (k, v) in b {
                a.insert(k.clone(), v.clone());
            }
        }
        ctx
    }

    #[test]
    fn all_six_contracts_render_text_and_html() {
        let templates = MailTemplates::new();
        for id in [
            EmailTemplateId::OrderConfirmation,
            EmailTemplateId::Invoice,
            EmailTemplateId::ShipmentTracking,
            EmailTemplateId::GuestTrackingLink,
            EmailTemplateId::PasswordReset,
            EmailTemplateId::WithdrawalAcknowledgment,
        ] {
            let full = full_ctx(id);
            let text = templates.render(id, MailTemplateVariant::Text, &full);
            let html = templates.render(id, MailTemplateVariant::Html, &full);
            assert!(text.is_ok(), "{id:?} text render failed: {:?}", text.err());
            assert!(html.is_ok(), "{id:?} html render failed: {:?}", html.err());
            assert!(!text.unwrap().is_empty());
            assert!(!html.unwrap().contains("<script"));
        }
    }

    #[test]
    fn html_escapes_user_data_and_text_does_not() {
        let templates = MailTemplates::new();
        let text = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Text,
                &ctx(),
            )
            .expect("text renders");
        let html = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Html,
                &ctx(),
            )
            .expect("html renders");
        // The product name contains raw HTML: it must appear escaped in HTML, verbatim in text.
        assert!(
            html.contains("Pull &lt; géant &gt;"),
            "HTML must escape: {html}"
        );
        assert!(
            !html.contains("Pull < géant >"),
            "raw HTML must never appear"
        );
        assert!(text.contains("Pull < géant >"), "text keeps the raw value");
        // Money display strings are rendered verbatim.
        assert!(html.contains("76,53 €"));
        assert!(text.contains("76,53 €"));
    }

    #[test]
    fn templates_contain_no_tracking_pixel_or_promo() {
        let templates = MailTemplates::new();
        for id in [
            EmailTemplateId::OrderConfirmation,
            EmailTemplateId::Invoice,
            EmailTemplateId::ShipmentTracking,
            EmailTemplateId::GuestTrackingLink,
            EmailTemplateId::PasswordReset,
            EmailTemplateId::WithdrawalAcknowledgment,
        ] {
            for variant in [MailTemplateVariant::Text, MailTemplateVariant::Html] {
                let out = templates
                    .render(id, variant, &full_ctx(id))
                    .expect("renders");
                assert!(
                    !out.contains("<img"),
                    "{id:?} {variant:?} must not embed images/pixels"
                );
                assert!(!out.contains("utm_"), "no tracking parameters");
            }
        }
    }
}
