use std::sync::OnceLock;

use gelyan_ext::AccountingDocumentKind;
use gelyan_types::GelyanError;
use harfrust::{Buffer, ShapeOptions, ShaperFont};
use jiff::civil::Date;
use krilla::SerializeSettings;
use krilla::color::rgb;
use krilla::configure::{ConfigurationBuilder, validate::Archival};
use krilla::embed::{AssociationKind, EmbeddedFile, MimeType};
use krilla::geom::{PathBuilder, Point, Rect};
use krilla::metadata::{DateTime, Metadata};
use krilla::page::PageSettings;
use krilla::paint::Fill;
use krilla::surface::Surface;
use krilla::text::{Font, GlyphId, KrillaGlyph};

use super::{Document, Party, PostalAddress, VatCategory, XML_FILENAME, render_error};

const FONT: &[u8] = include_bytes!("assets/Inter-Regular.ttf");
const XMP: &str = include_str!("facturx.xmp");
const XMP_SCHEMA: &str = include_str!("facturx-schema.xmp");
const LEFT: u16 = 42;
const RIGHT: u16 = 553;
const TOP: u16 = 110;
const BOTTOM: u16 = 774;
const INK: [u8; 3] = [24, 39, 50];
const ACCENT: [u8; 3] = [25, 82, 98];
const LIGHT: [u8; 3] = [231, 240, 241];

pub(super) fn render(doc: &Document, xml: Vec<u8>) -> Result<Vec<u8>, GelyanError> {
    static INTER: OnceLock<Option<Font>> = OnceLock::new();
    let font = INTER
        .get_or_init(|| Font::new(FONT.into(), 0))
        .as_ref()
        .ok_or_else(|| render_error("invalid embedded Inter font"))?;
    static SHAPING_FONT: OnceLock<Option<harfrust::Font>> = OnceLock::new();
    let shaping_font = SHAPING_FONT
        .get_or_init(|| harfrust::Font::new(FONT, 0))
        .as_ref()
        .ok_or_else(|| render_error("invalid Inter shaping font"))?;
    let layout = Layout {
        font,
        shaping_font: ShaperFont::new(shaping_font),
    };
    let configuration = ConfigurationBuilder::new()
        .with_archival_validator(Archival::A3_B)
        .finish()
        .map_err(|error| render_error(format!("{error:?}")))?;
    let mut pdf = krilla::Document::new_with(SerializeSettings {
        configuration,
        ..Default::default()
    });
    let issued_at = doc.issued_at.to_utc();
    let meta_date = DateTime::new(u16::try_from(issued_at.year()).map_err(render_error)?)
        .month(issued_at.month().into())
        .day(issued_at.day())
        .hour(issued_at.hour())
        .minute(issued_at.minute())
        .second(issued_at.second())
        .utc_offset_hour(0)
        .utc_offset_minute(0);
    pdf.set_metadata(
        Metadata::new()
            .title(format!("{} {}", doc.title(), doc.number))
            .authors(vec![doc.seller.name.clone()])
            .language("fr-FR".to_owned())
            .creation_date(meta_date),
    );
    pdf.embed_file(EmbeddedFile {
        path: XML_FILENAME.to_owned(),
        mime_type: MimeType::new("text/xml"),
        description: Some("Données de facturation Factur-X EN 16931".to_owned()),
        association_kind: AssociationKind::Alternative,
        data: xml.into(),
        modification_date: Some(meta_date),
        compress: None,
        location: None,
    })
    .ok_or_else(|| render_error("duplicate embedded XML"))?;

    layout.draw(&mut pdf, doc)?;
    let bytes = pdf
        .finish()
        .map_err(|error| render_error(format!("{error:?}")))?;
    add_facturx_metadata(&bytes)
}

fn add_facturx_metadata(bytes: &[u8]) -> Result<Vec<u8>, GelyanError> {
    let mut pdf = lopdf::Document::load_mem(bytes).map_err(render_error)?;
    let metadata = pdf
        .catalog()
        .and_then(|catalog| catalog.get(b"Metadata"))
        .and_then(lopdf::Object::as_reference)
        .map_err(render_error)?;
    let stream = pdf
        .get_object_mut(metadata)
        .and_then(lopdf::Object::as_stream_mut)
        .map_err(render_error)?;
    let packet = std::str::from_utf8(&stream.content).map_err(render_error)?;
    let (beginning, end) = packet
        .split_once("</pdfaExtension:schemas>")
        .ok_or_else(|| render_error("missing PDF/A extension schemas in krilla metadata"))?;
    let (schemas, end_of_schemas) = beginning
        .rsplit_once("</rdf:Bag>")
        .ok_or_else(|| render_error("missing PDF/A extension schema bag"))?;
    let (metadata, end) = end
        .rsplit_once("</rdf:RDF>")
        .ok_or_else(|| render_error("missing RDF root in krilla metadata"))?;
    // Both sets of declarations share the one pdfaExtension:schemas property.
    stream.set_content(format!(
        "{schemas}{XMP_SCHEMA}</rdf:Bag>{end_of_schemas}</pdfaExtension:schemas>{metadata}{XMP}</rdf:RDF>{end}"
    ).into_bytes());

    let mut result = Vec::with_capacity(bytes.len() + XMP.len());
    pdf.save_to(&mut result).map_err(render_error)?;
    Ok(result)
}

struct Layout<'a> {
    font: &'a Font,
    shaping_font: ShaperFont<'a, 'a>,
}

struct TextRow {
    cells: Vec<(u16, String)>,
    size: u16,
    leading: u16,
    color: [u8; 3],
    band: bool,
}

impl Layout<'_> {
    fn draw(&self, pdf: &mut krilla::Document, doc: &Document) -> Result<(), GelyanError> {
        let pages = self.paginate(self.rows(doc));
        let settings = PageSettings::from_wh(595.276, 841.89)
            .ok_or_else(|| render_error("invalid A4 page dimensions"))?;
        let title = format!("{} {}", doc.title(), doc.number);
        for (index, rows) in pages.iter().enumerate() {
            let mut page = pdf.start_page_with(settings.clone());
            let mut surface = page.surface();
            self.band(&mut surface, LEFT, 38, RIGHT, 41, ACCENT);
            self.text(&mut surface, LEFT, 71, 22, ACCENT, &title)?;
            self.text(
                &mut surface,
                LEFT,
                91,
                10,
                INK,
                &format!(
                    "Date d’émission {}  ·  Commande {}",
                    french_date(doc.issue_date),
                    doc.order_number
                ),
            )?;
            let mut y = TOP;
            for row in rows {
                if row.band {
                    self.band(&mut surface, LEFT, y - 2, RIGHT, y + row.leading - 2, LIGHT);
                }
                for (x, value) in &row.cells {
                    self.text(
                        &mut surface,
                        *x,
                        y + row.size + 1,
                        row.size,
                        row.color,
                        value,
                    )?;
                }
                y += row.leading;
            }
            self.band(&mut surface, LEFT, 797, RIGHT, 798, ACCENT);
            let page_number = format!("Page {} / {}", index + 1, pages.len());
            self.text(&mut surface, LEFT, 814, 9, INK, &doc.number)?;
            self.text(
                &mut surface,
                RIGHT.saturating_sub(self.width(&page_number, 9)),
                814,
                9,
                INK,
                &page_number,
            )?;
            surface.finish();
            page.finish();
        }
        Ok(())
    }

    fn rows(&self, doc: &Document) -> Vec<TextRow> {
        let mut rows = vec![self.heading("Vendeur")];
        self.party(&mut rows, &doc.seller);
        rows.push(self.heading("Acheteur"));
        self.party(&mut rows, &doc.buyer);
        if let Some(address) = &doc.delivery_address {
            rows.push(self.heading(if doc.is_pickup_delivery {
                "Livraison (Point relais)"
            } else {
                "Livraison"
            }));
            if let Some(name) = &doc.delivery_name {
                self.paragraph(&mut rows, name);
            }
            self.address(&mut rows, address);
        }
        if let Some(delivered) = doc.delivery_date {
            self.paragraph(&mut rows, &format!("Livré le {}", french_date(delivered)));
        }
        if let Some((number, date)) = &doc.referenced_invoice {
            self.paragraph(
                &mut rows,
                &format!("Facture de référence {number} du {}", french_date(*date)),
            );
        }

        rows.push(self.line_heading());
        for line in &doc.lines {
            let vat = vat_label(line.vat);
            let quantity = line.quantity.normalize().to_string().replace('.', ",");
            let price = doc.money_display(line.net_unit_price(doc.minor_units));
            let amount = doc.money_display(line.net);
            for (index, text) in self.wrap(&line.name, 220, 10).into_iter().enumerate() {
                let mut row = self.row(text);
                if index == 0 {
                    row.cells.extend([
                        (self.align_right(&quantity, 310, 10), quantity.clone()),
                        (self.align_right(&price, 408, 10), price.clone()),
                        (self.align_right(&vat, 466, 10), vat.clone()),
                        (self.align_right(&amount, RIGHT - 6, 10), amount.clone()),
                    ]);
                }
                rows.push(row);
            }
            if !line.sku.is_empty() {
                self.paragraph(&mut rows, &format!("Réf. {}", line.sku));
            }
            if let Some(allowance) = &line.allowance {
                self.amount(
                    &mut rows,
                    &format!("Remise ({})", allowance.label),
                    doc.money_display(-allowance.amount),
                    false,
                );
            }
        }

        for entry in &doc.allowances_charges {
            let amount = if entry.charge {
                entry.amount
            } else {
                -entry.amount
            };
            self.amount(&mut rows, &entry.label, doc.money_display(amount), false);
        }
        if !doc.applied_rules.is_empty() {
            rows.push(self.heading(if doc.channel_tax_included {
                "Remises commerciales appliquées (commande TTC)"
            } else {
                "Remises commerciales appliquées (commande HT)"
            }));
            for rule in &doc.applied_rules {
                let title = match &rule.coupon_code {
                    Some(code) => format!("{} (code {})", rule.label, code),
                    None => rule.label.clone(),
                };
                if let Some(display) = &rule.discount_amount_display {
                    self.amount(&mut rows, &title, format!("-{display}"), false);
                }
                if let Some(ship_display) = &rule.shipping_discount_display {
                    let ship_title = format!("{title} · livraison");
                    self.amount(&mut rows, &ship_title, format!("-{ship_display}"), false);
                }
            }
        }
        rows.push(self.heading("Ventilation TVA"));
        for tax in &doc.vat_breakdown {
            let label = format!(
                "{} · Base HT {}",
                vat_label(tax.vat),
                doc.money_display(tax.net),
            );
            self.amount(&mut rows, &label, doc.money_display(tax.tax), false);
            if let Some(exemption) = &tax.exemption_text {
                self.paragraph(&mut rows, exemption);
            }
        }

        rows.push(self.heading("Totaux"));
        self.amount(
            &mut rows,
            "Total HT",
            doc.money_display(doc.total_excluding_tax()),
            false,
        );
        self.amount(
            &mut rows,
            "Total TVA",
            doc.money_display(doc.tax_total),
            false,
        );
        if !doc.rounding.is_zero() {
            self.amount(
                &mut rows,
                "Ajustement d’arrondi",
                doc.money_display(doc.rounding),
                false,
            );
        }
        self.amount(
            &mut rows,
            "Total TTC",
            doc.money_display(doc.grand_total),
            true,
        );
        let due_label = match doc.kind {
            AccountingDocumentKind::Invoice => {
                self.amount(
                    &mut rows,
                    "Montant réglé",
                    doc.money_display(doc.prepaid()),
                    false,
                );
                "Reste à payer"
            }
            AccountingDocumentKind::CreditMemo => "Montant de l’avoir",
        };
        self.amount(
            &mut rows,
            due_label,
            doc.money_display(doc.grand_total - doc.prepaid()),
            false,
        );
        if let Some(payment) = doc.payment {
            self.paragraph(
                &mut rows,
                &format!("Mode de paiement de la commande · {}", payment.label()),
            );
        }
        self.paragraph(&mut rows, &doc.payment_terms);
        for note in &doc.notes {
            self.paragraph(&mut rows, note);
        }
        if let Some(footer) = &doc.legal_footer {
            rows.push(self.heading("Mentions légales"));
            self.paragraph(&mut rows, footer);
        }
        rows
    }

    fn paginate(&self, rows: Vec<TextRow>) -> Vec<Vec<TextRow>> {
        let mut pages = Vec::new();
        let mut page = Vec::new();
        let mut y = TOP;
        for row in rows {
            // Reserve room for the first content row after a section heading.
            if y + row.leading + if row.band { 17 } else { 0 } > BOTTOM {
                pages.push(std::mem::take(&mut page));
                y = TOP;
            }
            y += row.leading;
            page.push(row);
        }
        if !page.is_empty() {
            pages.push(page);
        }
        pages
    }

    fn line_heading(&self) -> TextRow {
        let mut row = self.heading("Désignation");
        row.cells.extend([
            (278, "Qté".to_owned()),
            (330, "Prix unit. HT".to_owned()),
            (431, "TVA".to_owned()),
            (497, "Total HT".to_owned()),
        ]);
        row
    }

    fn party(&self, rows: &mut Vec<TextRow>, party: &Party) {
        self.paragraph(rows, &party.name);
        self.address(rows, &party.address);
        for (label, value) in [
            ("SIREN", &party.siren),
            ("SIRET", &party.siret),
            ("TVA intracommunautaire", &party.vat_number),
        ] {
            if let Some(value) = value {
                self.paragraph(rows, &format!("{label} · {value}"));
            }
        }
    }

    fn address(&self, rows: &mut Vec<TextRow>, address: &PostalAddress) {
        self.paragraph(rows, &address.street_line1);
        if let Some(line) = &address.street_line2 {
            self.paragraph(rows, line);
        }
        self.paragraph(
            rows,
            &format!(
                "{} {} · {}",
                address.postcode, address.city, address.country_code
            ),
        );
    }

    fn heading(&self, text: &str) -> TextRow {
        TextRow {
            cells: vec![(LEFT + 6, text.to_owned())],
            size: 11,
            leading: 22,
            color: ACCENT,
            band: true,
        }
    }

    fn row(&self, text: String) -> TextRow {
        TextRow {
            cells: vec![(LEFT + 6, text)],
            size: 10,
            leading: 17,
            color: INK,
            band: false,
        }
    }

    fn paragraph(&self, rows: &mut Vec<TextRow>, text: &str) {
        rows.extend(
            self.wrap(text, RIGHT - LEFT - 12, 10)
                .into_iter()
                .map(|line| self.row(line)),
        );
    }

    fn amount(&self, rows: &mut Vec<TextRow>, label: &str, amount: String, prominent: bool) {
        let mut lines = self.wrap(label, 375, 10).into_iter();
        if let Some(first) = lines.next() {
            let mut row = if prominent {
                self.heading(&first)
            } else {
                self.row(first)
            };
            row.cells
                .push((self.align_right(&amount, RIGHT - 6, row.size), amount));
            rows.push(row);
        }
        rows.extend(lines.map(|line| self.row(line)));
    }

    fn band(
        &self,
        surface: &mut Surface<'_>,
        left: u16,
        top: u16,
        right: u16,
        bottom: u16,
        color: [u8; 3],
    ) {
        if let Some(rect) = Rect::from_ltrb(left.into(), top.into(), right.into(), bottom.into()) {
            let mut path = PathBuilder::new();
            path.push_rect(rect);
            if let Some(path) = path.finish() {
                self.fill(surface, color);
                surface.draw_path(&path);
            }
        }
    }

    fn fill(&self, surface: &mut Surface<'_>, [r, g, b]: [u8; 3]) {
        surface.set_fill(Some(Fill {
            paint: rgb::Color::new(r, g, b).into(),
            ..Default::default()
        }));
    }

    fn text(
        &self,
        surface: &mut Surface<'_>,
        x: u16,
        y: u16,
        size: u16,
        color: [u8; 3],
        text: &str,
    ) -> Result<(), GelyanError> {
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        harfrust::shape(&self.shaping_font, &mut buffer, ShapeOptions::default())
            .map_err(render_error)?;

        let infos = buffer.glyph_infos();
        let mut offsets: Vec<_> = infos.iter().map(|glyph| glyph.cluster as usize).collect();
        offsets.sort_unstable();
        offsets.dedup();
        let normalize = |metric: i32| {
            let [units_per_em, value] = [
                self.font.units_per_em(),
                i16::try_from(metric).unwrap_or_default().into(),
            ];
            value / units_per_em
        };
        let glyphs: Vec<_> = infos
            .iter()
            .zip(buffer.glyph_positions())
            .map(|(info, pos)| {
                let start = info.cluster as usize;
                let next_cluster = offsets.partition_point(|offset| *offset <= start);
                let end = offsets.get(next_cluster).copied().unwrap_or(text.len());
                KrillaGlyph::new(
                    GlyphId::new(info.glyph_id),
                    normalize(pos.x_advance),
                    normalize(pos.x_offset),
                    normalize(pos.y_offset),
                    normalize(pos.y_advance),
                    start..end,
                    None,
                )
            })
            .collect();

        self.fill(surface, color);
        surface.draw_glyphs(
            Point::from_xy(x.into(), y.into()),
            &glyphs,
            self.font.clone(),
            text,
            size.into(),
            false,
        );
        Ok(())
    }

    fn width(&self, text: &str, size: u16) -> u16 {
        let units_per_em = u64::from(self.shaping_font.units_per_em());
        let units: u64 = text
            .chars()
            .map(|ch| {
                self.shaping_font
                    .nominal_glyph(u32::from(ch))
                    .map(|glyph| self.shaping_font.glyph_h_advance(glyph))
                    .and_then(|advance| u64::try_from(advance).ok())
                    .unwrap_or(units_per_em)
            })
            .sum();
        u16::try_from((units * u64::from(size)).div_ceil(units_per_em)).unwrap_or(u16::MAX)
    }

    fn align_right(&self, text: &str, right: u16, size: u16) -> u16 {
        right.saturating_sub(self.width(text, size))
    }

    fn wrap(&self, text: &str, maximum: u16, size: u16) -> Vec<String> {
        let mut output = Vec::new();
        for paragraph in text.lines() {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                if !line.is_empty()
                    && self
                        .width(&line, size)
                        .saturating_add(self.width(word, size))
                        .saturating_add(size)
                        > maximum
                {
                    output.push(std::mem::take(&mut line));
                }
                if !line.is_empty() {
                    line.push(' ');
                }
                // Long merchant references can exceed the width even on a line of their own.
                for ch in word.chars() {
                    if self.width(&line, size) + self.width(ch.encode_utf8(&mut [0; 4]), size)
                        > maximum
                    {
                        output.push(std::mem::take(&mut line));
                    }
                    line.push(ch);
                }
            }
            if !line.is_empty() {
                output.push(line);
            }
        }
        output
    }
}

fn french_date(date: Date) -> String {
    format!("{:02}/{:02}/{:04}", date.day(), date.month(), date.year())
}

fn vat_label(vat: super::Vat) -> String {
    match vat.category {
        VatCategory::S | VatCategory::Z => {
            format!("{} %", vat.rate.normalize().to_string().replace('.', ","))
        }
        VatCategory::E => "Exonérée".to_owned(),
        VatCategory::G => "Exportation".to_owned(),
        VatCategory::K => "UE · exonérée".to_owned(),
        VatCategory::AE => "Autoliquidation".to_owned(),
        VatCategory::O => "Hors TVA".to_owned(),
    }
}
