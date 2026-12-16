use std::path::Path;

use super::VatCategory::{E, S};
use super::document::{discount_residuals, outside_vat_scope};

use super::*;

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn vat(rate: &str) -> Vat {
    Vat {
        category: S,
        rate: dec(rate),
    }
}

fn line(name: &str, quantity: &str, unit_price: &str, net: &str, vat: Vat) -> Line {
    Line {
        name: name.to_owned(),
        sku: "REF-001".to_owned(),
        quantity: dec(quantity),
        unit_price: dec(unit_price),
        net: dec(net),
        vat,
        allowances: Vec::new(),
    }
}

fn discounted_line(
    name: &str,
    quantity: &str,
    unit_price: &str,
    allowance_amount: &str,
    allowance_label: &str,
    net: &str,
    vat: Vat,
) -> Line {
    Line {
        name: name.to_owned(),
        sku: "REF-001".to_owned(),
        quantity: dec(quantity),
        unit_price: dec(unit_price),
        net: dec(net),
        vat,
        allowances: vec![LineAllowance {
            amount: dec(allowance_amount),
            reason_code: "95",
            label: allowance_label.to_owned(),
        }],
    }
}

fn tax(vat: Vat, base: &str, amount: &str) -> VatBreakdown {
    VatBreakdown {
        vat,
        net: dec(base),
        tax: dec(amount),
        exemption_code: None,
        exemption_text: None,
    }
}

fn ship(vat: Vat, amount: &str) -> AllowanceCharge {
    AllowanceCharge {
        label: "Frais de port".to_owned(),
        reason_code: Some("FC"),
        amount: dec(amount),
        charge: true,
        vat,
    }
}

fn fixtures() -> [(&'static str, Document); 7] {
    let std = vat("20");
    let reduced = vat("5.5");
    let exempt = Vat {
        category: E,
        rate: Decimal::ZERO,
    };
    let paris = PostalAddress {
        street_line1: "2 rue des Fleurs".to_owned(),
        city: "Paris".to_owned(),
        postcode: "75002".to_owned(),
        country_code: "FR".to_owned(),
        ..PostalAddress::default()
    };
    let seller = Party {
        name: "Atelier de l’Érable & Cie".to_owned(),
        address: paris.clone(),
        siren: Some("732829320".to_owned()),
        siret: Some("73282932000074".to_owned()),
        vat_number: Some("FR44732829320".to_owned()),
    };
    let buyer = Party {
        name: "Léa Dœuf".to_owned(),
        address: paris.clone(),
        siren: None,
        siret: None,
        vat_number: None,
    };
    let b2c = Document {
        kind: AccountingDocumentKind::Invoice,
        number: "INV-2026-000001".to_owned(),
        order_number: "ORD-2026-000001".to_owned(),
        issue_date: Date::new(2026, 12, 9).unwrap(),
        issued_at: time::macros::datetime!(2026-12-09 12:00 UTC),
        referenced_invoice: None,
        seller,
        buyer,
        delivery_name: None,
        is_pickup_delivery: false,
        delivery_address: Some(paris),
        delivery_date: Some(Date::new(2026, 12, 8).unwrap()),
        currency: CurrencyCode::EUR,
        minor_units: 2,
        channel_tax_included: false,
        lines: vec![line("Écharpe « Granite »", "2", "50", "100", std)],
        allowances_charges: vec![],
        applied_rules: vec![],
        vat_breakdown: vec![tax(std, "100", "20")],
        line_total: dec("100"),
        tax_total: dec("20"),
        rounding: Decimal::ZERO,
        grand_total: dec("120"),
        payment: Some(PaymentMeans::Card),
        payment_terms: "Paiement comptant à la commande.".to_owned(),
        notes: vec!["Commande réglée intégralement.".to_owned()],
        legal_footer: Some(
            "Atelier de l’Érable, SAS au capital de 10 000 € · RCS Paris.".to_owned(),
        ),
    };
    let multi = Document {
        number: "INV-2026-000002".to_owned(),
        delivery_date: None,
        lines: vec![
            line("Écharpe « Granite »", "2", "50", "100", std),
            line("Carnet illustré", "1", "20", "20", reduced),
        ],
        allowances_charges: vec![ship(std, "10")],
        vat_breakdown: vec![tax(std, "110", "22"), tax(reduced, "20", "1.1")],
        line_total: dec("120"),
        tax_total: dec("23.10"),
        rounding: dec("0.01"),
        grand_total: dec("153.11"),
        ..b2c.clone()
    };
    let micro = Document {
        number: "INV-2026-000003".to_owned(),
        seller: Party {
            vat_number: None,
            ..b2c.seller.clone()
        },
        lines: vec![line("Écharpe « Granite »", "2", "50", "100", exempt)],
        vat_breakdown: vec![VatBreakdown {
            exemption_code: Some("VATEX-FR-FRANCHISE".to_owned()),
            exemption_text: Some("TVA non applicable, art. 293 B du CGI".to_owned()),
            ..tax(exempt, "100", "0")
        }],
        tax_total: Decimal::ZERO,
        grand_total: dec("100"),
        ..b2c.clone()
    };
    let b2b = Document {
        number: "INV-2026-000004".to_owned(),
        buyer: Party {
            name: "Établissements Victor".to_owned(),
            siren: Some("552100554".to_owned()),
            vat_number: Some("FR96552100554".to_owned()),
            ..b2c.buyer.clone()
        },
        payment: Some(PaymentMeans::BankTransfer),
        payment_terms: "Paiement par virement à la commande. Pas d’escompte pour paiement anticipé. En cas de retard, pénalités égales à trois fois le taux d’intérêt légal et indemnité forfaitaire de 40 € pour frais de recouvrement.".to_owned(),
        ..b2c.clone()
    };
    let credit = Document {
        kind: AccountingDocumentKind::CreditMemo,
        number: "CM-2026-000001".to_owned(),
        issue_date: Date::new(2026, 12, 10).unwrap(),
        issued_at: time::macros::datetime!(2026-12-10 12:00 UTC),
        referenced_invoice: Some((multi.number.clone(), multi.issue_date)),
        lines: vec![line("Écharpe « Granite »", "1", "50", "50", std)],
        allowances_charges: vec![
            ship(std, "5"),
            AllowanceCharge {
                label: "Ajustement commercial".to_owned(),
                reason_code: None,
                amount: dec("2"),
                charge: false,
                vat: std,
            },
        ],
        vat_breakdown: vec![tax(std, "53", "10.6")],
        line_total: dec("50"),
        tax_total: dec("10.6"),
        grand_total: dec("63.60"),
        notes: vec!["Retour partiel de la commande.".to_owned()],
        payment_terms: "Avoir à rembourser selon les conditions de la commande.".to_owned(),
        ..b2c.clone()
    };
    let pickup = Document {
        number: "INV-2026-000005".to_owned(),
        order_number: "ORD-2026-000005".to_owned(),
        delivery_name: Some("LIBRAIRIE VOLTAIRE RELAIS".to_owned()),
        is_pickup_delivery: true,
        delivery_address: Some(PostalAddress {
            street_line1: "14 BOULEVARD VOLTAIRE".to_owned(),
            street_line2: Some("ANGLE RUE OBERKAMPF".to_owned()),
            city: "PARIS".to_owned(),
            postcode: "75011".to_owned(),
            country_code: "FR".to_owned(),
            region: None,
        }),
        ..multi.clone()
    };
    let coupon_discount = Document {
        number: "INV-2026-000006".to_owned(),
        order_number: "ORD-2026-000006".to_owned(),
        delivery_date: None,
        lines: vec![
            discounted_line(
                "Écharpe « Granite »",
                "2",
                "50",
                "15",
                "Offre bienvenue -15 %",
                "85",
                std,
            ),
            discounted_line(
                "Carnet illustré",
                "1",
                "20",
                "3",
                "Offre bienvenue -15 %",
                "17",
                reduced,
            ),
        ],
        allowances_charges: vec![ship(std, "6")],
        applied_rules: vec![
            AppliedRuleNote {
                label: "Offre bienvenue -15 %".to_owned(),
                coupon_code: Some("BIENVENUE15".to_owned()),
                discount_amount_display: Some("18,00 €".to_owned()),
                shipping_discount_display: None,
            },
            AppliedRuleNote {
                label: "Frais de port réduits".to_owned(),
                coupon_code: None,
                discount_amount_display: None,
                shipping_discount_display: Some("4,00 €".to_owned()),
            },
        ],
        vat_breakdown: vec![tax(std, "91", "18.2"), tax(reduced, "17", "0.94")],
        line_total: dec("102"),
        tax_total: dec("19.14"),
        rounding: Decimal::ZERO,
        grand_total: dec("127.14"),
        ..b2c.clone()
    };
    [
        ("01-b2c-20", b2c),
        ("02-multi-rate-shipping", multi),
        ("03-franchise-293b", micro),
        ("04-b2b-siren-vat", b2b),
        ("05-partial-credit-note", credit),
        ("06-pickup-point-delivery", pickup),
        ("07-coupon-discount", coupon_discount),
    ]
}

#[test]
fn normative_fixtures() {
    let output = std::env::var_os("GELYAN_FACTURX_FIXTURES_DIR");
    for (name, doc) in fixtures() {
        let xml = xml::serialize(&doc).unwrap();
        let bytes = render(&doc).unwrap();
        let pdf = lopdf::Document::load_mem(&bytes).unwrap();
        let catalog = pdf.catalog().unwrap();
        assert!(catalog.has(b"OutputIntents"), "{name}");
        let files = catalog.get(b"AF").unwrap().as_array().unwrap();
        assert_eq!(files.len(), 1);
        let reference = files[0].as_reference().unwrap();
        let file = pdf.get_dictionary(reference).unwrap();
        assert_eq!(
            file.get(b"AFRelationship").unwrap().as_name().unwrap(),
            b"Alternative"
        );
        assert_eq!(
            file.get(b"F").unwrap().as_str().unwrap(),
            XML_FILENAME.as_bytes()
        );
        let attached = file
            .get(b"EF")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"F")
            .unwrap()
            .as_reference()
            .unwrap();
        let stream = pdf.get_object(attached).unwrap().as_stream().unwrap();
        assert_eq!(
            stream.dict.get(b"Subtype").unwrap().as_name().unwrap(),
            b"text/xml"
        );
        assert_eq!(stream.get_plain_content().unwrap(), xml);
        let names = catalog
            .get(b"Names")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"EmbeddedFiles")
            .unwrap()
            .as_dict()
            .unwrap();
        assert!(names.has(b"Names"));
        let metadata = catalog.get(b"Metadata").unwrap().as_reference().unwrap();
        let xmp = pdf.get_object(metadata).unwrap().as_stream().unwrap();
        let xmp = std::str::from_utf8(&xmp.content).unwrap();
        assert!(xmp.contains("<pdfaid:part>3</pdfaid:part>"));
        assert!(xmp.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
        assert!(xmp.contains("<fx:ConformanceLevel>EN 16931</fx:ConformanceLevel>"));
        if let Some(output) = &output {
            let path = Path::new(output).join(name);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("document.pdf"), &bytes).unwrap();
            std::fs::write(path.join(XML_FILENAME), &xml).unwrap();
        }
    }
}

#[test]
fn invoice_with_long_descriptions_paginates() {
    let [(_, mut doc), ..] = fixtures();
    doc.lines[0].name = "Une description à conserver sur plusieurs lignes. ".repeat(120);
    let bytes = render(&doc).unwrap();
    let pdf = lopdf::Document::load_mem(&bytes).unwrap();
    assert!(pdf.get_pages().len() > 1);
}

#[test]
fn outside_vat_scope_omits_rate_from_all_groups() {
    let [(_, mut doc), ..] = fixtures();
    let outside = Vat {
        category: VatCategory::O,
        rate: Decimal::ZERO,
    };
    doc.lines[0].vat = outside;
    doc.allowances_charges.push(ship(outside, "5"));
    doc.seller.vat_number = None;
    doc.tax_total = Decimal::ZERO;
    doc.grand_total = dec("105");
    doc.vat_breakdown = vec![VatBreakdown {
        exemption_code: Some("VATEX-EU-O".to_owned()),
        exemption_text: Some("Hors champ de la TVA".to_owned()),
        ..tax(outside, "105", "0")
    }];
    let xml = String::from_utf8(xml::serialize(&doc).unwrap()).unwrap();
    assert_eq!(
        xml.matches("<ram:CategoryCode>O</ram:CategoryCode>")
            .count(),
        3
    );
    assert!(!xml.contains("ram:RateApplicablePercent"));
    assert!(xml.contains("VATEX-EU-O"));
}

#[test]
fn mixed_outside_scope_document_keeps_seller_vat_number() {
    let [(_, mut doc), ..] = fixtures();
    let outside = Vat {
        category: VatCategory::O,
        rate: Decimal::ZERO,
    };
    doc.lines
        .push(line("Prestation hors champ", "1", "10", "10", outside));
    doc.vat_breakdown.push(VatBreakdown {
        exemption_code: Some("VATEX-EU-O".to_owned()),
        exemption_text: Some("Hors champ de la TVA".to_owned()),
        ..tax(outside, "10", "0")
    });
    doc.line_total = dec("110");
    doc.grand_total = dec("130");

    // Only a document whose VAT groups are ALL outside scope drops BT-31/BT-48.
    assert!(!outside_vat_scope(&doc.vat_breakdown));
    assert!(outside_vat_scope(&[tax(outside, "10", "0")]));

    // A mixed O+S document must pass validation and keep the seller VAT registration.
    validate_document(&doc).unwrap();
    let xml = String::from_utf8(xml::serialize(&doc).unwrap()).unwrap();
    assert!(xml.contains("schemeID=\"VA\""));
    assert!(xml.contains("FR44732829320"));
}

#[test]
fn franchise_fc_tax_registration_only_for_category_e() {
    let [_, _, (_, micro), ..] = fixtures();
    let xml = String::from_utf8(xml::serialize(&micro).unwrap()).unwrap();
    assert!(xml.contains("schemeID=\"FC\""));

    let [(_, mut doc), ..] = fixtures();
    let ae = Vat {
        category: VatCategory::AE,
        rate: Decimal::ZERO,
    };
    doc.seller.vat_number = None;
    doc.lines[0].vat = ae;
    doc.vat_breakdown = vec![VatBreakdown {
        exemption_code: Some("VATEX-EU-AE".to_owned()),
        exemption_text: Some("Autoliquidation de la TVA".to_owned()),
        ..tax(ae, "100", "0")
    }];
    doc.tax_total = Decimal::ZERO;
    doc.grand_total = dec("100");
    validate_document(&doc).unwrap();
    let xml = String::from_utf8(xml::serialize(&doc).unwrap()).unwrap();
    assert!(!xml.contains("schemeID=\"FC\""));
    assert!(xml.contains("VATEX-EU-AE"));
}

#[test]
fn signed_discount_residuals_reconcile_per_vat_group() {
    let std = vat("20");
    let reduced = vat("5.5");
    let lines = vec![
        line("Écharpe « Granite »", "1", "100", "100", std),
        line("Carnet illustré", "1", "50", "50", reduced),
    ];
    // Group 20% carries a +5 allowance residual, group 5.5% a -2 charge residual.
    let breakdown = vec![tax(std, "95", "19"), tax(reduced, "52", "2.86")];
    let residuals = discount_residuals(&lines, &[], &breakdown, dec("3")).unwrap();
    assert_eq!(residuals.len(), 2);
    assert!(!residuals[0].charge && residuals[0].amount == dec("5"));
    assert!(residuals[1].charge && residuals[1].amount == dec("2"));
    let signed: Decimal = residuals
        .iter()
        .map(|entry| {
            if entry.charge {
                -entry.amount
            } else {
                entry.amount
            }
        })
        .sum();
    assert_eq!(signed, dec("3"));

    // A discount that does not reconcile with the signed residuals still fails the render.
    assert!(discount_residuals(&lines, &[], &breakdown, dec("4")).is_err());

    // The signed residuals keep BT-106/BT-107/BT-108/BT-109 consistent.
    let [(_, mut doc), ..] = fixtures();
    doc.lines = lines;
    doc.allowances_charges = residuals;
    doc.vat_breakdown = breakdown;
    doc.line_total = dec("150");
    doc.tax_total = dec("21.86");
    doc.grand_total = dec("168.86");
    validate_document(&doc).unwrap();
    assert_eq!(doc.allowance_charge_total(false), dec("5"));
    assert_eq!(doc.total_excluding_tax(), dec("147"));
}

#[test]
fn coupon_discount_fixture_emits_bg27_line_allowances_and_code_95() {
    let [.., (name, doc)] = fixtures();
    assert_eq!(name, "07-coupon-discount");
    validate_document(&doc).unwrap();
    let xml = String::from_utf8(xml::serialize(&doc).unwrap()).unwrap();
    assert_eq!(
        xml.matches("<ram:ReasonCode>95</ram:ReasonCode>").count(),
        2
    );
    assert_eq!(
        xml.matches("<ram:Reason>Offre bienvenue -15 %</ram:Reason>")
            .count(),
        2
    );
    assert!(xml.contains("<ram:ChargeAmount>50</ram:ChargeAmount>"));
    assert!(xml.contains("<ram:ActualAmount>15</ram:ActualAmount>"));
    assert!(xml.contains("<ram:LineTotalAmount>85</ram:LineTotalAmount>"));
    assert!(xml.contains("<ram:ChargeAmount>20</ram:ChargeAmount>"));
    assert!(xml.contains("<ram:ActualAmount>3</ram:ActualAmount>"));
    assert!(xml.contains("<ram:LineTotalAmount>17</ram:LineTotalAmount>"));
    assert!(xml.contains("<ram:ReasonCode>FC</ram:ReasonCode>"));
    assert!(xml.contains("<ram:ActualAmount>6</ram:ActualAmount>"));
}
