#!/usr/bin/env python3
"""Check the Kopang demo catalogue and rebuild its French photo brief.

Source of truth: the four CSV files of crates/gelyan-core/data/demo/, embedded in gelyan-cli.
The brief itself stays in docs/design/kopang/demo/photo-brief.html.
Usage: python3 scripts/build-demo-brief.py [--check]
--check validates the data and fails when photo-brief.html is stale. Standard library only.
"""
import csv
import html
import re
import sys
from collections import Counter
from decimal import Decimal
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "crates/gelyan-core/data/demo"
BRIEF = ROOT / "docs/design/kopang/demo/photo-brief.html"
LOTS = {
    "1": "Lot 1 · Pilote (à valider avant la suite)",
    "2": "Lot 2 · Visuels du site",
    "3": "Lot 3 · Première couleur de chaque produit",
    "4": "Lot 4 · Autres couleurs",
    "5": "Lot 5 · Photos portées et en situation",
    "6": "Lot 6 · Détails de matière",
}
KINDS = {"packshot": "Produit seul", "worn": "Porté", "detail": "Détail", "ambiance": "En situation"}


def read(name):
    with open(DATA / name, encoding="utf-8", newline="") as handle:
        return list(csv.DictReader(handle))


def problems(products, photos, descriptions, overrides):
    found = []

    def need(ok, message):
        if not ok:
            found.append(message)

    skus = {p["sku"] for p in products}
    need(len(products) == 100 and len(skus) == 100, "expected 100 products with distinct SKUs")
    need(len({p["slug"] for p in products}) == 100, "duplicate slug")
    need(len({p["file"] for p in photos}) == len(photos), "duplicate photo file name")
    need(len({p["id"] for p in photos}) == len(photos), "duplicate photo id")
    shots = {(p["sku"], p["colour"]) for p in photos if p["kind"] == "packshot"}
    for p in products:
        sku, colours = p["sku"], p["colours"].split("|")
        sizes = len(p["sizes"].split("|"))
        need(re.fullmatch(r"KPG-[A-Z]+", sku), f"{sku}: bad SKU")
        need(re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", p["slug"]), f"{sku}: bad slug")
        need(Decimal(p["price_ttc"]) > 0, f"{sku}: bad price")
        need(not p["promo_ttc"] or Decimal(p["promo_ttc"]) < Decimal(p["price_ttc"]), f"{sku}: bad promotion")
        need(p["type"] != "configurable" or int(p["variants"]) == len(colours) * sizes, f"{sku}: variant count")
        need(p["type"] == "virtual" or p["weight_g"], f"{sku}: missing weight")
        need(bool(p["unit_measure"]) == bool(p["unit_quantity"]), f"{sku}: unit pair")
        for colour in colours:
            need((sku, colour) in shots, f"{sku}: no packshot for « {colour} »")
        for other in p["related"].split("|"):
            need(other in skus and other != sku, f"{sku}: unknown related product {other}")
    for photo in photos:
        need(not photo["sku"] or photo["sku"] in skus, f"{photo['id']}: unknown SKU")
        need(photo["lot"] in LOTS, f"{photo['id']}: unknown batch")
        need((photo["status"] == "supplied") == bool(photo["existing_file"]), f"{photo['id']}: status")
        need(re.fullmatch(r"(\d{4}-\d{2})?", photo["documented_date"]), f"{photo['id']}: documented date")
    texts = {d["sku"]: d["description_fr"] for d in descriptions}
    need(set(texts) == skus and len(descriptions) == len(skus), "expected one description per product")
    for sku, text in texts.items():
        need(40 <= len(text.split()) <= 80, f"{sku}: {len(text.split())} words in the description, expected 40 to 80")
        need("!" not in text, f"{sku}: exclamation mark in the description")
    options = {p["sku"]: (p["colours"].split("|"), p["sizes"].split("|")) for p in products}
    for row in overrides:
        colours, sizes = options.get(row["sku"], ([], []))
        need(row["sku"] in options, f"variant-overrides: unknown SKU {row['sku']}")
        need(row["colour"] in ["", *colours], f"variant-overrides: {row['sku']} has no colour « {row['colour']} »")
        need(row["size"] in ["", *sizes], f"variant-overrides: {row['sku']} has no size « {row['size']} »")
        need(row["reason"], f"variant-overrides: {row['sku']} without a reason")
    return found


def render(products, photos):
    e = html.escape
    names = {p["sku"]: p for p in products}
    todo = [p for p in photos if p["status"] == "to_generate"]
    # Once every photo is supplied, the progress filter and counter have nothing to show.
    progress = "" if todo else ' style="display:none"'
    parts = []
    for lot, title in LOTS.items():
        rows = [p for p in photos if p["lot"] == lot]
        count = sum(p["status"] == "to_generate" for p in rows)
        parts.append(f'<section data-lot="{lot}"><h2>{e(title)} <small>{count} à générer</small></h2>')
        for p in rows:
            product = names.get(p["sku"])
            title_fr = product["name_fr"] if product else "Site · " + p["kind"].replace("-", " ")
            meta = [p["id"]] + ([KINDS[p["kind"]], p["colour"]] if product else [])
            meta += [p["ratio"], p["min_size"].replace("x", " × ") + " px minimum"]
            done = p["status"] == "supplied"
            state = (
                f'<span class="ok">Déjà fournie : {e(p["existing_file"])}</span>'
                if done
                else f'<label><input type="checkbox" data-id="{p["id"]}"> Livrée</label>'
            )
            body = "" if done else f'<p class="prompt">{e(p["prompt_en"])}</p><button data-copy="prompt">Copier le prompt</button> '
            parts.append(
                f'<article><h3>{e(title_fr)}</h3><p class="meta">{e(" · ".join(m for m in meta if m))}</p>'
                f'<p><code>{e(p["file"])}</code></p>{body}'
                f'<button data-copy="code">Copier le nom</button> {state}</article>'
            )
        parts.append("</section>")
    options = "".join(f'<option value="{k}">{e(v)}</option>' for k, v in LOTS.items())
    listing = "".join(
        f"<tr><td>{p['n']}</td><td>{e(p['name_fr'])}<br><small>{e(p['short_description_fr'])}</small></td>"
        f"<td>{e(p['category'])}</td><td>{e(p['colours'].replace('|', ', '))}</td><td>{e(p['sizes'].replace('|', ', '))}</td>"
        f"<td>{p['price_ttc'].replace('.', ',')} €{'<br>promo ' + p['promo_ttc'].replace('.', ',') + ' €' if p['promo_ttc'] else ''}</td></tr>"
        for p in products
    )
    return f"""<!DOCTYPE html>
<!-- Generated by scripts/build-demo-brief.py from crates/gelyan-core/data/demo/. Do not edit. -->
<html lang="fr"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Kopang · Brief photo de la boutique démo</title><style>
*{{box-sizing:border-box}}body{{margin:0;background:#f7f7f5;color:#0e0e0e;font:16px/1.5 Inter,system-ui,sans-serif}}
main,header{{max-width:1080px;margin:auto;padding:16px}}h1,h2{{line-height:1.15}}h2{{border-top:2px solid;padding-top:16px;margin-top:40px}}
h2 small,.meta,td small{{color:#5a5a5a;font-weight:400;font-size:14px}}h3{{margin:0;font-size:18px}}
.bar{{position:sticky;top:0;background:#f7f7f5;border-bottom:2px solid;padding:8px 16px;display:flex;gap:16px;flex-wrap:wrap;align-items:center;z-index:1}}
article{{background:#fff;border:1px solid #767676;padding:16px;margin:12px 0}}article p{{margin:6px 0}}article.done{{opacity:.6}}
.prompt{{white-space:pre-wrap}}code{{overflow-wrap:anywhere}}button,select{{font:inherit;min-width:0;min-height:44px;padding:6px 14px;border:2px solid #0e0e0e;background:#fff;border-radius:0;cursor:pointer;max-width:100%}}
:focus-visible{{outline:3px solid #0e0e0e;outline-offset:3px}}label{{display:inline-flex;max-width:100%;align-items:center;gap:8px;min-height:44px}}input{{width:22px;height:22px}}.ok{{color:#1e6b3a;font-weight:600}}
.scroll{{overflow-x:auto}}table{{border-collapse:collapse;min-width:760px;width:100%;font-size:14px}}td,th{{text-align:left;vertical-align:top;border-bottom:1px solid #d2d2cc;padding:8px}}
</style></head><body><header><h1>Brief photo de la boutique démo Kopang</h1>
<p>{len(products)} produits, {len(photos)} photos : {len(photos) - len(todo)} déjà fournies, {len(todo)} à générer.</p>
<ol><li>Les six lots sont validés depuis le 26 décembre 2026. Pour refaire une photo, pars de la première photo du même produit : même produit, mêmes détails. Son prompt est dans <code>photos.csv</code>.</li>
<li>Donne au générateur, en image de référence, <code>kpg-cabas__noir__packshot.jpg</code> (décor) et, pour toute autre vue d’un produit, sa première photo livrée, même si c’est la photo portée.</li>
<li>Enregistre en JPEG, sRGB, 10 Mo au plus, sans texte ni logo, avec le nom exact affiché.</li>
<li>Dépose les fichiers à plat dans <code>var/demo-assets/originals/</code>. Ce dossier n’est jamais versionné.</li>
<li>Outil prévu : Nano Banana 3. Signale tout fichier produit avec un autre outil : l’origine de chaque photo est consignée.</li></ol></header>
<div class="bar"><label>Lot <select id="lot"><option value="">Tous</option>{options}</select></label>
<label{progress}><input type="checkbox" id="left"> Seulement ce qui reste</label><strong id="count" role="status"{progress}></strong></div>
<main>{"".join(parts)}<section><h2>Les 100 produits</h2><div class="scroll" tabindex="0" role="region" aria-label="Liste des produits"><table><thead><tr><th>N°</th><th>Produit</th><th>Rayon</th><th>Couleurs</th><th>Tailles</th><th>Prix TTC</th></tr></thead><tbody>{listing}</tbody></table></div></section></main>
<script>
const KEY='kopang-photo-brief',boxes=[...document.querySelectorAll('[data-id]')];let saved=[];
try{{saved=JSON.parse(localStorage.getItem(KEY))||[]}}catch{{}}
const lot=document.getElementById('lot'),left=document.getElementById('left');
function draw(){{const n=boxes.filter(b=>b.checked).length;document.getElementById('count').textContent=n+' / '+boxes.length+' livrées';
for(const a of document.querySelectorAll('article')){{const b=a.querySelector('[data-id]'),d=!b||b.checked;a.classList.toggle('done',d);a.hidden=left.checked&&d}}
for(const s of document.querySelectorAll('[data-lot]'))s.hidden=lot.value!==''&&s.dataset.lot!==lot.value}}
for(const b of boxes){{b.checked=saved.includes(b.dataset.id);b.addEventListener('change',()=>{{try{{localStorage.setItem(KEY,JSON.stringify(boxes.filter(x=>x.checked).map(x=>x.dataset.id)))}}catch{{}}draw()}})}}
lot.addEventListener('change',draw);left.addEventListener('change',draw);draw();
document.addEventListener('click',async ev=>{{const b=ev.target.closest('[data-copy]');if(!b)return;const n=b.closest('article').querySelector(b.dataset.copy==='code'?'code':'.prompt'),old=b.textContent;
try{{await navigator.clipboard.writeText(n.textContent);b.textContent='Copié'}}catch{{getSelection().selectAllChildren(n);b.textContent='Sélectionné : Ctrl+C'}}setTimeout(()=>b.textContent=old,1500)}});
</script></body></html>
"""


def main():
    products, photos = read("products.csv"), read("photos.csv")
    found = problems(products, photos, read("descriptions.csv"), read("variant-overrides.csv"))
    page = render(products, photos)
    if "--check" in sys.argv[1:]:
        if not BRIEF.exists() or BRIEF.read_text(encoding="utf-8") != page:
            found.append("photo-brief.html is stale: run python3 scripts/build-demo-brief.py")
    elif not found:
        BRIEF.write_text(page, encoding="utf-8")
    if found:
        sys.exit("\n".join(found))
    todo = [p["lot"] for p in photos if p["status"] == "to_generate"]
    by_batch = f" by batch: {dict(sorted(Counter(todo).items()))}" if todo else ""
    print(f"{len(products)} products, {len(photos)} photos, {len(todo)} to generate{by_batch}")


if __name__ == "__main__":
    main()
