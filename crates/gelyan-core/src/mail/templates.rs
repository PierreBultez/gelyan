//! Original MiniJinja templates for the P1.3 transactional message contracts.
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
pub const TEMPLATE_NAMES: [&str; 15] = [
    "order_confirmation",
    "invoice",
    "shipment_tracking",
    "guest_tracking_link",
    "password_reset",
    "withdrawal_acknowledgment",
    "privacy_verification",
    "privacy_export_ready",
    "privacy_response",
    "email_verification",
    "account_exists",
    "email_change_verification",
    "email_change_notice",
    "password_changed",
    "contact_message",
];

macro_rules! template {
    ($name:literal) => {
        include_str!(concat!("templates/", $name))
    };
}

/// Compiled template environment (templates embedded at compile time).
pub struct MailTemplates {
    env: Result<Environment<'static>, minijinja::Error>,
}

impl Default for MailTemplates {
    fn default() -> Self {
        Self::new()
    }
}

impl MailTemplates {
    #[must_use]
    pub fn new() -> Self {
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
            (
                "privacy_verification.txt",
                template!("privacy_verification.txt"),
            ),
            (
                "privacy_verification.html",
                template!("privacy_verification.html"),
            ),
            (
                "privacy_export_ready.txt",
                template!("privacy_export_ready.txt"),
            ),
            (
                "privacy_export_ready.html",
                template!("privacy_export_ready.html"),
            ),
            ("privacy_response.txt", template!("privacy_response.txt")),
            ("privacy_response.html", template!("privacy_response.html")),
            (
                "email_verification.txt",
                template!("email_verification.txt"),
            ),
            (
                "email_verification.html",
                template!("email_verification.html"),
            ),
            ("account_exists.txt", template!("account_exists.txt")),
            ("account_exists.html", template!("account_exists.html")),
            (
                "email_change_verification.txt",
                template!("email_change_verification.txt"),
            ),
            (
                "email_change_verification.html",
                template!("email_change_verification.html"),
            ),
            (
                "email_change_notice.txt",
                template!("email_change_notice.txt"),
            ),
            (
                "email_change_notice.html",
                template!("email_change_notice.html"),
            ),
            ("password_changed.txt", template!("password_changed.txt")),
            ("password_changed.html", template!("password_changed.html")),
            ("contact_message.txt", template!("contact_message.txt")),
            ("contact_message.html", template!("contact_message.html")),
        ];
        Self {
            env: Self::compile(sources),
        }
    }

    fn compile(
        sources: &[(&'static str, &'static str)],
    ) -> Result<Environment<'static>, minijinja::Error> {
        let mut env = Environment::new();
        // Strict: a missing field FAILS the render (it never silently renders empty), so an
        // incomplete context can never produce a message that omits mandatory content.
        env.set_undefined_behavior(minijinja::UndefinedBehavior::Strict);
        for &(name, source) in sources {
            // `.html` names are auto-escaped by minijinja's default callback.
            env.add_template(name, source)?;
        }
        Ok(env)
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
            .as_ref()
            .map_err(|err| GelyanError::Internal {
                message: format!("invalid embedded mail template: {err}"),
            })?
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

    #[test]
    fn invalid_embedded_template_returns_an_error_on_render() {
        let templates = MailTemplates {
            env: MailTemplates::compile(&[("order_confirmation.txt", "{{")]),
        };
        assert!(matches!(
            templates.render(EmailTemplateId::OrderConfirmation, MailTemplateVariant::Text, &json!({})),
            Err(GelyanError::Internal { message }) if message.contains("invalid embedded mail template")
        ));
    }

    pub(crate) fn order_ctx() -> serde_json::Value {
        json!({
            "shop": { "name": "Kopang", "origin": "https://kopang.example", "contact_email": "contact@kopang.example" },
            "seller": { "legal_name": "Kopang SAS", "contact_email": "contact@kopang.example", "address": "1 rue de l'Exemple, 75001, Paris, FR", "siren": "123456789", "vat_number": null },
            "locale": "fr-FR",
            "order": {
                "number": "ORD-2026-000001",
                "created_at_display": "lundi 19 octobre 2026 à 17:26 (UTC+02:00)",
                "payment_status_code": "pending",
                "payment_status_label": "Virement bancaire en attente",
                "provider_code": "bank_transfer",
                "items": [ { "name": "Pull < géant >", "sku": "KP-PULL-01", "qty": "1", "unit_price_display": "59,00 €", "row_total_display": "59,00 €" } ],
                "withdrawal_excluded_items": [],
                "subtotal_display": "59,00 €",
                "shipping_display": "4,90 €",
                "tax_display": "12,63 €",
                "has_discount": false,
                "discount_display": "0,00 €",
                "grand_total_display": "76,53 €",
                "total_paid_display": "0,00 €",
                "amount_due_display": "76,53 €"
            },
            "buyer": { "first_name": "Léa", "last_name": "Martin" },
            "contract": {
                "terms_version": "cgv-2026-12",
                "terms_accepted_at_display": "lundi 19 octobre 2026 à 17:25 (UTC+02:00)",
                "terms_attachment": "conditions-generales-cgv-2026-12.txt",
                "terms_sha256": "0".repeat(64),
                "information_version": crate::mail::contract::CONTRACT_INFO_VERSION,
                "information_text": crate::mail::contract::CONTRACT_INFO_TEXT_V1,
                "withdrawal_form_version": crate::mail::contract::WITHDRAWAL_FORM_VERSION,
                "withdrawal_form_text": crate::mail::contract::WITHDRAWAL_FORM_TEXT_V1
            },
            "withdrawal": { "days": 14, "url": "https://retractation.kopang.example/declarer" },
            "invoice": { "number": "FA-2026-000001", "order_number": "ORD-2026-000001", "issued_at_display": "lundi 19 octobre 2026 à 17:30 (UTC+02:00)", "grand_total_display": "76,53 €" },
            "shipment": { "number": "EXP-2026-000001", "order_number": "ORD-2026-000001", "shipped_at_display": "mardi 20 octobre 2026 à 09:00 (UTC+02:00)", "items": [ { "name": "Pull", "qty": "1" } ], "tracks": [ { "carrier_label": "Colissimo", "tracking_number": "6A123", "tracking_url": "https://www.colissimo.fr/suivi?numero=6A123" } ] }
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
        }
    }

    fn full_ctx(id: EmailTemplateId) -> serde_json::Value {
        let mut ctx = order_ctx();
        let extra = crate::mail::render::synthetic_context(id, &settings());
        if let (Some(a), Some(b)) = (ctx.as_object_mut(), extra.as_object()) {
            for (k, v) in b {
                if !matches!(k.as_str(), "shop" | "seller") {
                    a.insert(k.clone(), v.clone());
                }
            }
        }
        ctx
    }

    #[test]
    fn all_contracts_render_text_and_html() {
        let templates = MailTemplates::new();
        for id in EmailTemplateId::ALL {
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
    fn a_missing_mandatory_field_fails_instead_of_rendering_empty() {
        let templates = MailTemplates::new();
        let mut ctx = order_ctx();
        if let Some(contract) = ctx.get_mut("contract").and_then(|c| c.as_object_mut()) {
            contract.remove("withdrawal_form_text");
        }
        assert!(
            templates
                .render(
                    EmailTemplateId::OrderConfirmation,
                    MailTemplateVariant::Text,
                    &ctx
                )
                .is_err()
        );
    }

    #[test]
    fn order_confirmation_reproduces_the_frozen_documents() {
        let templates = MailTemplates::new();
        for variant in [MailTemplateVariant::Text, MailTemplateVariant::Html] {
            let out = templates
                .render(EmailTemplateId::OrderConfirmation, variant, &order_ctx())
                .expect("renders");
            assert!(
                out.contains("Rayez la mention inutile"),
                "{variant:?}: model form"
            );
            assert!(out.contains("L217-3"), "{variant:?}: contract information");
            assert!(out.contains("conditions-generales-cgv-2026-12.txt"));
            // MiniJinja's HTML auto-escape encodes `/` as `&#x2f;` (decoded by every client).
            assert!(
                out.replace("&#x2f;", "/")
                    .contains("https://retractation.kopang.example/declarer")
            );
        }
    }

    #[test]
    fn order_confirmation_lists_rules_as_already_deducted() {
        // Review CR-01: the subtotal and shipping are already net of discounts, so each rule is
        // shown as an amount already deducted, never as a second subtraction.
        let templates = MailTemplates::new();
        let mut ctx = order_ctx();
        ctx["order"]["applied_rules"] = json!([
            { "label": "Bienvenue -10 %", "discount_display": "5,90 €" }
        ]);
        let text = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Text,
                &ctx,
            )
            .unwrap();
        assert!(
            text.contains("Remise déjà déduite (Bienvenue -10 %) : -5,90 €"),
            "{text}"
        );
        let html = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Html,
                &ctx,
            )
            .unwrap();
        assert!(
            html.contains("Remise déjà déduite (Bienvenue -10 %)"),
            "{html}"
        );
    }

    #[test]
    fn html_escapes_user_data_and_text_does_not() {
        let templates = MailTemplates::new();
        let text = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Text,
                &order_ctx(),
            )
            .expect("text renders");
        let html = templates
            .render(
                EmailTemplateId::OrderConfirmation,
                MailTemplateVariant::Html,
                &order_ctx(),
            )
            .expect("html renders");
        assert!(
            html.contains("Pull &lt; géant &gt;"),
            "HTML must escape: {html}"
        );
        assert!(
            !html.contains("Pull < géant >"),
            "raw HTML must never appear"
        );
        assert!(text.contains("Pull < géant >"), "text keeps the raw value");
        assert!(html.contains("76,53 €"));
        assert!(text.contains("76,53 €"));
    }

    #[test]
    fn templates_contain_no_tracking_pixel_or_promo() {
        let templates = MailTemplates::new();
        for id in EmailTemplateId::ALL {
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
