//! Factur-X EN 16931 documents, rendered from issued accounting records.

mod document;
mod pdf;
mod storage;
mod xml;

pub(crate) use xml::is_xml_char;

use std::fmt::Display;

use gelyan_ext::AccountingDocumentKind;
use gelyan_types::{CurrencyCode, GelyanError, Money, round_currency};
use jiff::civil::Date;
use rust_decimal::Decimal;
use serde::Deserialize;

pub(crate) use storage::{FacturxPurgeHandler, JOB_TYPE_ACCOUNTING_PURGE_FACTURX_PDF};
pub use storage::{
    FacturxRenderHandler, PrivatePdf, download_archived_pdf, download_pdf,
    recover_unsealed_documents, sweep_orphaned_facturx_blobs,
};

pub const PRIVATE_STORAGE_PREFIX: &str = "accounting";
const XML_FILENAME: &str = "factur-x.xml";

fn is_invoice(kind: AccountingDocumentKind) -> bool {
    kind == AccountingDocumentKind::Invoice
}

fn render_error(error: impl Display) -> GelyanError {
    GelyanError::Internal {
        message: format!("Factur-X: {error}"),
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct PostalAddress {
    street_line1: String,
    street_line2: Option<String>,
    city: String,
    region: Option<String>,
    postcode: String,
    country_code: String,
}

#[derive(Clone, Debug)]
struct Party {
    name: String,
    address: PostalAddress,
    siren: Option<String>,
    siret: Option<String>,
    vat_number: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
enum VatCategory {
    S,
    Z,
    E,
    AE,
    K,
    G,
    O,
}

impl VatCategory {
    const fn as_str(self) -> &'static str {
        match self {
            Self::S => "S",
            Self::Z => "Z",
            Self::E => "E",
            Self::AE => "AE",
            Self::K => "K",
            Self::G => "G",
            Self::O => "O",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Vat {
    category: VatCategory,
    rate: Decimal,
}

#[derive(Clone, Debug)]
struct VatBreakdown {
    vat: Vat,
    net: Decimal,
    tax: Decimal,
    exemption_code: Option<String>,
    exemption_text: Option<String>,
}

#[derive(Clone, Debug)]
struct LineAllowance {
    amount: Decimal,
    reason_code: &'static str,
    label: String,
}

#[derive(Clone, Debug)]
struct Line {
    sku: String,
    name: String,
    quantity: Decimal,
    unit_price: Decimal,
    net: Decimal,
    vat: Vat,
    /// EN 16931 BG-27: one line allowance per cart price rule share (BT-139 = that rule's label).
    allowances: Vec<LineAllowance>,
}

#[derive(Clone, Debug)]
struct AppliedRuleNote {
    label: String,
    coupon_code: Option<String>,
    discount_amount_display: Option<String>,
    shipping_discount_display: Option<String>,
}

#[derive(Clone, Debug)]
struct AllowanceCharge {
    label: String,
    reason_code: Option<&'static str>,
    amount: Decimal,
    charge: bool,
    vat: Vat,
}

#[derive(Clone, Copy, Debug)]
enum PaymentMeans {
    Card,
    BankTransfer,
}

impl PaymentMeans {
    const fn code(self) -> &'static str {
        match self {
            Self::Card => "48",
            Self::BankTransfer => "30",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Card => "Carte bancaire",
            Self::BankTransfer => "Virement bancaire",
        }
    }
}

#[derive(Clone, Debug)]
struct Document {
    kind: AccountingDocumentKind,
    number: String,
    order_number: String,
    issue_date: Date,
    issued_at: time::OffsetDateTime,
    referenced_invoice: Option<(String, Date)>,
    seller: Party,
    buyer: Party,
    delivery_name: Option<String>,
    is_pickup_delivery: bool,
    delivery_address: Option<PostalAddress>,
    delivery_date: Option<Date>,
    currency: CurrencyCode,
    minor_units: u32,
    channel_tax_included: bool,
    lines: Vec<Line>,
    allowances_charges: Vec<AllowanceCharge>,
    applied_rules: Vec<AppliedRuleNote>,
    vat_breakdown: Vec<VatBreakdown>,
    line_total: Decimal,
    tax_total: Decimal,
    rounding: Decimal,
    grand_total: Decimal,
    payment: Option<PaymentMeans>,
    payment_terms: String,
    notes: Vec<String>,
    legal_footer: Option<String>,
}

impl Document {
    fn title(&self) -> &'static str {
        match self.kind {
            AccountingDocumentKind::Invoice => "Facture",
            AccountingDocumentKind::CreditMemo => "Avoir",
        }
    }

    fn allowance_charge_total(&self, charge: bool) -> Decimal {
        self.allowances_charges
            .iter()
            .filter(|entry| entry.charge == charge)
            .map(|entry| entry.amount)
            .sum()
    }

    fn total_excluding_tax(&self) -> Decimal {
        self.line_total + self.allowance_charge_total(true) - self.allowance_charge_total(false)
    }

    fn prepaid(&self) -> Decimal {
        match self.kind {
            AccountingDocumentKind::Invoice => self.grand_total,
            AccountingDocumentKind::CreditMemo => Decimal::ZERO,
        }
    }

    fn money_display(&self, value: Decimal) -> String {
        Money::rounded(value, self.currency, self.minor_units)
            .display_for_locale_with_minor_units("fr-FR", self.minor_units)
    }
}

impl Line {
    fn net_unit_price(&self, minor_units: u32) -> Decimal {
        let allowance: Decimal = self.allowances.iter().map(|entry| entry.amount).sum();
        let gross = self.net + allowance;
        // Preserve the frozen pre-discount HT unit price when it reproduces `net + allowance`.
        // A residual cent allocated across lines can change the effective net unit price.
        if round_currency(self.unit_price * self.quantity, minor_units) == gross {
            self.unit_price
        } else {
            gross / self.quantity
        }
    }
}

fn render(document: &Document) -> Result<Vec<u8>, GelyanError> {
    validate_document(document)?;
    let xml = xml::serialize(document)?;
    pdf::render(document, xml)
}

fn validate_document(doc: &Document) -> Result<(), GelyanError> {
    if [&doc.seller, &doc.buyer].into_iter().any(|party| {
        party.name.trim().is_empty()
            || party.address.country_code.len() != 2
            || !party
                .address
                .country_code
                .bytes()
                .all(|byte| byte.is_ascii_uppercase())
    }) {
        return Err(render_error(
            "missing party name or ISO country in accounting snapshot",
        ));
    }
    for tax in &doc.vat_breakdown {
        match tax.vat.category {
            VatCategory::S | VatCategory::Z | VatCategory::G if doc.seller.vat_number.is_none() => {
                return Err(render_error(
                    "missing seller VAT number in accounting snapshot",
                ));
            }
            VatCategory::K if doc.seller.vat_number.is_none() || doc.buyer.vat_number.is_none() => {
                return Err(render_error("missing VAT identifier for intra-EU supply"));
            }
            VatCategory::E | VatCategory::AE
                if doc.seller.vat_number.is_none() && doc.seller.siren.is_none() =>
            {
                return Err(render_error(
                    "missing seller tax identifier for VAT exemption",
                ));
            }
            _ => {}
        }
    }
    for allowance in doc.lines.iter().flat_map(|line| &line.allowances) {
        if allowance.amount <= Decimal::ZERO || allowance.label.trim().is_empty() {
            return Err(render_error(
                "line allowance must have positive amount and non-empty reason",
            ));
        }
    }
    if doc.lines.iter().map(|line| line.net).sum::<Decimal>() != doc.line_total
        || doc
            .vat_breakdown
            .iter()
            .map(|entry| entry.net)
            .sum::<Decimal>()
            != doc.total_excluding_tax()
        || doc
            .vat_breakdown
            .iter()
            .map(|entry| entry.tax)
            .sum::<Decimal>()
            != doc.tax_total
        || doc.total_excluding_tax() + doc.tax_total + doc.rounding != doc.grand_total
    {
        return Err(render_error(
            "line totals, VAT breakdown and document totals do not reconcile",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
