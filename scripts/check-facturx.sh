#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
if [[ $# -gt 1 ]]; then
  echo "Usage: $0 [output-directory]" >&2
  exit 2
fi
output="$(realpath -m "${1:-target/facturx-validation}")"
tools="$output/tools"
artifacts="$output/fixtures"
mkdir -p "$tools" "$artifacts"

download() {
  local name="$1" digest="$2" url="$3"
  if [[ ! -f "$tools/$name" ]]; then
    # CI runners are often rate-limited (HTTP 429) by GitHub/Maven/PyPI right after
    # runner provisioning; retry 429/5xx/network errors with a longer budget instead of
    # failing the gate (the workflow also caches the verified tools).
    curl -fsSL --connect-timeout 20 --retry 12 --retry-delay 15 --retry-max-time 900 \
      --retry-all-errors "$url" -o "$tools/$name.tmp"
    mv "$tools/$name.tmp" "$tools/$name"
  fi
  printf '%s  %s\n' "$digest" "$tools/$name" | sha256sum --check --status
}

download cii.zip dd7335b711f2f492a2e1d23d81f76fae7979857fd538502465b89681263280f4 \
  https://github.com/ConnectingEurope/eInvoicing-EN16931/releases/download/validation-1.3.15/en16931-cii-1.3.15.zip
download saxon.jar 491d8edf4ec811d15c2b2417b007218b9b938f15e4dfbad004025beb4e70e960 \
  https://repo.maven.apache.org/maven2/net/sf/saxon/Saxon-HE/10.9/Saxon-HE-10.9.jar
download facturx.whl ddddf69ed66bb5ca8b08fd9437be77bc9b6c8809f8296cd847b981beea885f2d \
  https://files.pythonhosted.org/packages/68/31/e59cb677ca4308573cc4ee4f09da4e9e20da8d69efa85a5d66459351e7ef/factur_x-3.9-py3-none-any.whl
download verapdf.zip 04415ef3f149526a3048b9889723e81320ddf013bd891bcc7f0f297f3eadcc23 \
  https://software.verapdf.org/rel/1.30/verapdf-greenfield-1.30.4-installer.zip

unzip -oq "$tools/cii.zip" -d "$tools/cii"
unzip -oq "$tools/facturx.whl" 'facturx/xsd/facturx-en16931/*' -d "$tools"
if [[ ! -x "$tools/verapdf/verapdf" ]]; then
  unzip -oq "$tools/verapdf.zip" -d "$tools"
  "${PYTHON:-python3}" - "$tools" <<'PY'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

tools = Path(sys.argv[1])
root = ET.Element("AutomatedInstallation", langpack="eng")
panel = "com.izforge.izpack.panels."
ET.SubElement(root, panel + "htmlhello.HTMLHelloPanel", id="welcome")
target = ET.SubElement(root, panel + "target.TargetPanel", id="install_dir")
ET.SubElement(target, "installpath").text = str(tools / "verapdf")
packs = ET.SubElement(root, panel + "packs.PacksPanel", id="sdk_pack_select")
for index, name in enumerate(("GUI", "CLI", "Documentation", "Sample Plugins")):
    ET.SubElement(packs, "pack", index=str(index), name="veraPDF " + name,
                  selected="true" if name == "CLI" else "false")
ET.SubElement(root, panel + "install.InstallPanel", id="install")
ET.SubElement(root, panel + "finish.FinishPanel", id="finish")
ET.ElementTree(root).write(tools / "verapdf-install.xml", encoding="utf-8", xml_declaration=True)
PY
  "$tools/verapdf-greenfield-1.30.4/verapdf-install" "$tools/verapdf-install.xml"
fi

SQLX_OFFLINE=true GELYAN_FACTURX_FIXTURES_DIR="$artifacts" \
  cargo test --locked -p gelyan-core --lib accounting::facturx::tests::normative_fixtures -- --exact

fixtures=(01-b2c-20 02-multi-rate-shipping 03-franchise-293b 04-b2b-siren-vat 05-partial-credit-note 06-pickup-point-delivery 07-coupon-discount)
for fixture in "${fixtures[@]}"; do
  dir="$artifacts/$fixture"
  pdfdetach -savefile factur-x.xml -o "$dir/extracted.xml" "$dir/document.pdf"
  cmp "$dir/factur-x.xml" "$dir/extracted.xml"
  "$tools/verapdf/verapdf" --format xml --flavour 3b "$dir/document.pdf" > "$dir/verapdf.xml"
  java -jar "$tools/saxon.jar" "-s:$dir/extracted.xml" \
    "-xsl:$tools/cii/xslt/EN16931-CII-validation.xslt" "-o:$dir/schematron.xml"
done

# Real discounted orders (P1.4e review CR-06): the P4 PostgreSQL tests place, pay, invoice and credit
# a coupon order through the production code path (`load_document` from a TTC order, stacked rules)
# and dump the sealed PDFs, which go through the same three validators as the fixtures.
database_url="${DATABASE_URL:-${GELYAN_CORE_DATABASE_URL:-}}"
if [[ -z "$database_url" ]]; then
  echo "ERROR: set DATABASE_URL (gelyan_migrator) to validate the real discounted order PDFs." >&2
  exit 1
fi
orders="$artifacts/orders"
rm -rf "$orders"
mkdir -p "$orders"
SQLX_OFFLINE=true DATABASE_URL="$database_url" GELYAN_P4_FACTURX_DUMP_DIR="$orders" \
  cargo test --locked -p gelyan-core --test p1_4e_coupons p4_ -- --test-threads=1
for dir in "$orders"/*/; do
  dir="${dir%/}"
  pdfdetach -savefile factur-x.xml -o "$dir/extracted.xml" "$dir/document.pdf"
  "$tools/verapdf/verapdf" --format xml --flavour 3b "$dir/document.pdf" > "$dir/verapdf.xml"
  java -jar "$tools/saxon.jar" "-s:$dir/extracted.xml" \
    "-xsl:$tools/cii/xslt/EN16931-CII-validation.xslt" "-o:$dir/schematron.xml"
  fixtures+=("orders/$(basename "$dir")")
done
if [[ ${#fixtures[@]} -lt 11 ]]; then
  echo "ERROR: expected 4 real order PDFs (invoice, partial and final credit memos, stacked rules)." >&2
  exit 1
fi

"${PYTHON:-python3}" - "$tools" "$artifacts" "${fixtures[@]}" <<'PY'
import sys
from pathlib import Path
from lxml import etree

tools, artifacts = map(Path, sys.argv[1:3])
schema = etree.XMLSchema(etree.parse(str(tools / "facturx/xsd/facturx-en16931/Factur-X_1.07.3_EN16931.xsd")))
failed = False
for fixture in sys.argv[3:]:
    path = artifacts / fixture
    pdf_reports = etree.parse(str(path / "verapdf.xml")).findall(".//validationReport")
    pdf_ok = (len(pdf_reports) == 1
              and pdf_reports[0].get("isCompliant") == "true"
              and pdf_reports[0].get("jobEndStatus") == "normal")
    if not pdf_ok:
        for report in pdf_reports:
            for rule in report.findall(".//rule"):
                print(f"{fixture} PDF/A-3b: {rule.findtext('description')}", file=sys.stderr)
    xml_ok = schema.validate(etree.parse(str(path / "extracted.xml")))
    for error in schema.error_log:
        print(f"{fixture} XSD: {error.message}", file=sys.stderr)
    svrl = etree.parse(str(path / "schematron.xml"))
    namespace = "{http://purl.oclc.org/dsdl/svrl}"
    rules = svrl.findall(".//" + namespace + "fired-rule")
    errors = svrl.findall(".//" + namespace + "failed-assert")
    for error in errors:
        print(f"{fixture} Schematron: {error.findtext(namespace + 'text')}", file=sys.stderr)
    ok = pdf_ok and xml_ok and bool(rules) and not errors
    print(f"{fixture}: {'PASS (PDF/A-3b, XSD and EN 16931 Schematron)' if ok else 'FAIL'}")
    failed |= not ok
sys.exit(failed)
PY
