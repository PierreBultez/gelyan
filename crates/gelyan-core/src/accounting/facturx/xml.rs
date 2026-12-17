use std::io;

use gelyan_ext::AccountingDocumentKind;
use gelyan_types::GelyanError;
use jiff::civil::Date;
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesText, Event};
use rust_decimal::Decimal;

use super::{Document, Line, Party, PostalAddress, Vat, VatCategory, render_error};

type Xml = Writer<Vec<u8>>;

pub(super) fn serialize(doc: &Document) -> Result<Vec<u8>, GelyanError> {
    let mut xml = Writer::new(Vec::new());
    write_invoice(&mut xml, doc).map_err(render_error)?;
    Ok(xml.into_inner())
}

fn write_invoice(xml: &mut Xml, doc: &Document) -> io::Result<()> {
    xml.write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    xml.create_element("rsm:CrossIndustryInvoice")
        .with_attributes([
            ("xmlns:rsm", "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100"),
            ("xmlns:ram", "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100"),
            ("xmlns:udt", "urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100"),
            ("xmlns:qdt", "urn:un:unece:uncefact:data:standard:QualifiedDataType:100"),
        ])
        .write_inner_content(|w| {
            group(w, "rsm:ExchangedDocumentContext", |w| {
                group(w, "ram:GuidelineSpecifiedDocumentContextParameter", |w| {
                    text(w, "ram:ID", "urn:cen.eu:en16931:2017")
                })
            })?;
            group(w, "rsm:ExchangedDocument", |w| {
                text(w, "ram:ID", &doc.number)?;
                let code = match doc.kind {
                    AccountingDocumentKind::Invoice => "380",
                    AccountingDocumentKind::CreditMemo => "381",
                };
                text(w, "ram:TypeCode", code)?;
                date(w, "ram:IssueDateTime", "udt:DateTimeString", doc.issue_date)?;
                for note in doc.notes.iter().chain(doc.legal_footer.iter()) {
                    group(w, "ram:IncludedNote", |w| text(w, "ram:Content", note))?;
                }
                Ok(())
            })?;
            group(w, "rsm:SupplyChainTradeTransaction", |w| {
                for (idx, line) in doc.lines.iter().enumerate() {
                    line_item(w, idx + 1, line, doc.minor_units)?;
                }
                group(w, "ram:ApplicableHeaderTradeAgreement", |w| {
                    text(w, "ram:BuyerReference", &doc.order_number)?;
                    party(w, "ram:SellerTradeParty", &doc.seller, true, doc)?;
                    party(w, "ram:BuyerTradeParty", &doc.buyer, false, doc)?;
                    group(w, "ram:BuyerOrderReferencedDocument", |w| {
                        text(w, "ram:IssuerAssignedID", &doc.order_number)
                    })
                })?;
                group(w, "ram:ApplicableHeaderTradeDelivery", |w| {
                    if let Some(address) = &doc.delivery_address {
                        group(w, "ram:ShipToTradeParty", |w| {
                            optional(w, "ram:Name", doc.delivery_name.as_deref())?;
                            postal_address(w, address)
                        })?;
                    }
                    if let Some(delivered) = doc.delivery_date {
                        group(w, "ram:ActualDeliverySupplyChainEvent", |w| {
                            date(w, "ram:OccurrenceDateTime", "udt:DateTimeString", delivered)
                        })?;
                    }
                    Ok(())
                })?;
                group(w, "ram:ApplicableHeaderTradeSettlement", |w| settlement(w, doc))
            })
        })?;
    Ok(())
}

fn line_item(w: &mut Xml, index: usize, line: &Line, minor_units: u32) -> io::Result<()> {
    group(w, "ram:IncludedSupplyChainTradeLineItem", |w| {
        group(w, "ram:AssociatedDocumentLineDocument", |w| {
            text(w, "ram:LineID", &index.to_string())
        })?;
        group(w, "ram:SpecifiedTradeProduct", |w| {
            optional(w, "ram:SellerAssignedID", Some(&line.sku))?;
            text(w, "ram:Name", &line.name)
        })?;
        group(w, "ram:SpecifiedLineTradeAgreement", |w| {
            group(w, "ram:NetPriceProductTradePrice", |w| {
                decimal(w, "ram:ChargeAmount", line.net_unit_price(minor_units))
            })
        })?;
        group(w, "ram:SpecifiedLineTradeDelivery", |w| {
            attr(
                w,
                "ram:BilledQuantity",
                ("unitCode", "C62"),
                &line.quantity.normalize().to_string(),
            )
        })?;
        group(w, "ram:SpecifiedLineTradeSettlement", |w| {
            group(w, "ram:ApplicableTradeTax", |w| line_tax(w, line.vat))?;
            for allowance in &line.allowances {
                group(w, "ram:SpecifiedTradeAllowanceCharge", |w| {
                    group(w, "ram:ChargeIndicator", |w| {
                        text(w, "udt:Indicator", "false")
                    })?;
                    decimal(w, "ram:ActualAmount", allowance.amount)?;
                    text(w, "ram:ReasonCode", allowance.reason_code)?;
                    text(w, "ram:Reason", &allowance.label)
                })?;
            }
            group(
                w,
                "ram:SpecifiedTradeSettlementLineMonetarySummation",
                |w| decimal(w, "ram:LineTotalAmount", line.net),
            )
        })
    })
}

fn party(w: &mut Xml, tag: &str, party: &Party, seller: bool, doc: &Document) -> io::Result<()> {
    group(w, tag, |w| {
        if let Some(siret) = &party.siret {
            attr(w, "ram:GlobalID", ("schemeID", "0009"), siret)?;
        }
        text(w, "ram:Name", &party.name)?;
        if let Some(siren) = &party.siren {
            group(w, "ram:SpecifiedLegalOrganization", |w| {
                attr(w, "ram:ID", ("schemeID", "0002"), siren)
            })?;
        }
        postal_address(w, &party.address)?;
        if let Some(vat_number) = &party.vat_number {
            group(w, "ram:SpecifiedTaxRegistration", |w| {
                attr(w, "ram:ID", ("schemeID", "VA"), vat_number)
            })?;
        } else if seller
            && doc
                .vat_breakdown
                .iter()
                .any(|entry| entry.vat.category == VatCategory::E)
            && let Some(siren) = &party.siren
        {
            // BT-32 satisfies BR-E-02 for the French franchise without a BT-31 VAT ID.
            group(w, "ram:SpecifiedTaxRegistration", |w| {
                attr(w, "ram:ID", ("schemeID", "FC"), siren)
            })?;
        }
        Ok(())
    })
}

fn postal_address(w: &mut Xml, address: &PostalAddress) -> io::Result<()> {
    group(w, "ram:PostalTradeAddress", |w| {
        optional(w, "ram:PostcodeCode", Some(&address.postcode))?;
        optional(w, "ram:LineOne", Some(&address.street_line1))?;
        optional(w, "ram:LineTwo", address.street_line2.as_deref())?;
        optional(w, "ram:CityName", Some(&address.city))?;
        text(w, "ram:CountryID", &address.country_code)?;
        optional(w, "ram:CountrySubDivisionName", address.region.as_deref())
    })
}

fn settlement(w: &mut Xml, doc: &Document) -> io::Result<()> {
    let currency = doc.currency.to_string();
    text(w, "ram:InvoiceCurrencyCode", &currency)?;
    if let Some(payment) = doc.payment {
        group(w, "ram:SpecifiedTradeSettlementPaymentMeans", |w| {
            text(w, "ram:TypeCode", payment.code())
        })?;
    }
    for tax in &doc.vat_breakdown {
        group(w, "ram:ApplicableTradeTax", |w| {
            decimal(w, "ram:CalculatedAmount", tax.tax)?;
            text(w, "ram:TypeCode", "VAT")?;
            optional(w, "ram:ExemptionReason", tax.exemption_text.as_deref())?;
            decimal(w, "ram:BasisAmount", tax.net)?;
            text(w, "ram:CategoryCode", tax.vat.category.as_str())?;
            optional(w, "ram:ExemptionReasonCode", tax.exemption_code.as_deref())?;
            vat_rate(w, tax.vat)
        })?;
    }
    for entry in &doc.allowances_charges {
        group(w, "ram:SpecifiedTradeAllowanceCharge", |w| {
            group(w, "ram:ChargeIndicator", |w| {
                text(
                    w,
                    "udt:Indicator",
                    if entry.charge { "true" } else { "false" },
                )
            })?;
            decimal(w, "ram:ActualAmount", entry.amount)?;
            optional(w, "ram:ReasonCode", entry.reason_code)?;
            text(w, "ram:Reason", &entry.label)?;
            group(w, "ram:CategoryTradeTax", |w| line_tax(w, entry.vat))
        })?;
    }
    if !doc.payment_terms.is_empty() {
        group(w, "ram:SpecifiedTradePaymentTerms", |w| {
            text(w, "ram:Description", &doc.payment_terms)
        })?;
    }
    group(
        w,
        "ram:SpecifiedTradeSettlementHeaderMonetarySummation",
        |w| {
            decimal(w, "ram:LineTotalAmount", doc.line_total)?;
            for (is_charge, tag) in [
                (true, "ram:ChargeTotalAmount"),
                (false, "ram:AllowanceTotalAmount"),
            ] {
                let total = doc.allowance_charge_total(is_charge);
                if !total.is_zero() {
                    decimal(w, tag, total)?;
                }
            }
            decimal(w, "ram:TaxBasisTotalAmount", doc.total_excluding_tax())?;
            attr(
                w,
                "ram:TaxTotalAmount",
                ("currencyID", &currency),
                &doc.tax_total.normalize().to_string(),
            )?;
            if !doc.rounding.is_zero() {
                decimal(w, "ram:RoundingAmount", doc.rounding)?;
            }
            // EN 16931 applies BT-114 to BT-115 rather than to the tax-inclusive BT-112.
            decimal(w, "ram:GrandTotalAmount", doc.grand_total - doc.rounding)?;
            if doc.kind == AccountingDocumentKind::Invoice {
                decimal(w, "ram:TotalPrepaidAmount", doc.prepaid())?;
            }
            decimal(w, "ram:DuePayableAmount", doc.grand_total - doc.prepaid())
        },
    )?;
    if let Some((number, issued)) = &doc.referenced_invoice {
        group(w, "ram:InvoiceReferencedDocument", |w| {
            text(w, "ram:IssuerAssignedID", number)?;
            date(
                w,
                "ram:FormattedIssueDateTime",
                "qdt:DateTimeString",
                *issued,
            )
        })?;
    }
    Ok(())
}

fn line_tax(w: &mut Xml, vat: Vat) -> io::Result<()> {
    text(w, "ram:TypeCode", "VAT")?;
    text(w, "ram:CategoryCode", vat.category.as_str())?;
    vat_rate(w, vat)
}

fn vat_rate(w: &mut Xml, vat: Vat) -> io::Result<()> {
    if vat.category == VatCategory::O {
        return Ok(());
    }
    decimal(w, "ram:RateApplicablePercent", vat.rate)
}

fn date(w: &mut Xml, tag: &str, date_tag: &str, value: Date) -> io::Result<()> {
    group(w, tag, |w| {
        let compact = format!("{:04}{:02}{:02}", value.year(), value.month(), value.day());
        attr(w, date_tag, ("format", "102"), &compact)
    })
}

fn group(
    w: &mut Xml,
    tag: &str,
    contents: impl FnOnce(&mut Xml) -> io::Result<()>,
) -> io::Result<()> {
    w.create_element(tag).write_inner_content(contents)?;
    Ok(())
}

/// Whether `ch` may appear in XML 1.0 character data (the `Char` production). Shared with the
/// validation of the texts that end up in an invoice, so nothing accepted upstream can fail here.
pub(crate) fn is_xml_char(ch: char) -> bool {
    matches!(ch, '\u{9}' | '\u{A}' | '\u{D}' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

fn text(w: &mut Xml, tag: &str, value: &str) -> io::Result<()> {
    if !value.chars().all(is_xml_char) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid XML 1.0 character",
        ));
    }
    w.create_element(tag)
        .write_text_content(BytesText::new(value))?;
    Ok(())
}

fn attr(w: &mut Xml, tag: &str, attribute: (&str, &str), value: &str) -> io::Result<()> {
    w.create_element(tag)
        .with_attribute(attribute)
        .write_text_content(BytesText::new(value))?;
    Ok(())
}

fn decimal(w: &mut Xml, tag: &str, value: Decimal) -> io::Result<()> {
    text(w, tag, &value.normalize().to_string())
}

fn optional(w: &mut Xml, tag: &str, value: Option<&str>) -> io::Result<()> {
    if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
        text(w, tag, value)?;
    }
    Ok(())
}
