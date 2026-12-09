use std::path::Path;

use super::VatCategory::{E, S};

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

fn fixtures() -> [(&'static str, Document); 5] {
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
        delivery_address: Some(paris),
        delivery_date: Some(Date::new(2026, 12, 8).unwrap()),
        currency: CurrencyCode::EUR,
        minor_units: 2,
        lines: vec![line("Écharpe « Granite »", "2", "50", "100", std)],
        allowances_charges: vec![],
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
    [
        ("01-b2c-20", b2c),
        ("02-multi-rate-shipping", multi),
        ("03-franchise-293b", micro),
        ("04-b2b-siren-vat", b2b),
        ("05-partial-credit-note", credit),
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
