#!/usr/bin/env node
/**
 * Local Chronopost `PointRelaisServiceWS` mock for E2E and manual tests (zero dependency).
 *
 * Answers `recherchePointChronopostInter` and `rechercheDetailPointChronopost` (P1.4c), plus
 * `shippingMultiParcelV7` on `/shipping-cxf/ShippingServiceWS` and `cancelSkybill` on
 * `/tracking-cxf/TrackingServiceWS` (P1.4h), with original Gelyan fixtures shaped after the public
 * WSDLs. The WSDLs document neither error numbers nor message texts: those below are invented for
 * the tests and prove nothing about the real service.
 *
 *   GET  /health     200 {"ok":true,"mock":"chronopost"}
 *   GET  /__state    call counters and current fault injection (never the received credentials)
 *   POST /__control  update { delayMs, failStatus, truncate, blockCity, forceError, requireAccount,
 *                             removedPointIds, closedWeekPointIds, lookupDelays,
 *                             account, password, productCode,
 *                             labelMode, labelDelayMs, cancelMode }
 *
 * Label injection (`labelMode`, default `success`): success | refuse_weight | refuse_point |
 * carrier_refused | invalid_credentials (HTTP 500 SOAP Client fault, like CXF) | fault_server
 * (HTTP 500 SOAP Server fault) | quota (HTTP 429) | timeout (~7 s) | truncate | invalid_pdf |
 * slow. `labelDelayMs` adds a delay. `cancelMode` (default `success`): success | refused |
 * timeout | invalid_credentials (HTTP 500 SOAP Client fault) | fault_server (HTTP 500 SOAP
 * Server fault). `/__state` exposes `labelCalls` and `cancelCalls`.
 *   POST /__reset    default fixtures, zero counters, no fault
 *
 * `forceError` is `{ "code": 12, "message": "…" }`. `requireAccount: false` lets a search without
 * account succeed. Point `000101` deliberately shares its id with a Mondial Relay mock point.
 *
 * Env: CHRONOPOST_MOCK_HOST (127.0.0.1), CHRONOPOST_MOCK_PORT (12114)
 */
import { createServer } from 'node:http';

const HOST = process.env.CHRONOPOST_MOCK_HOST ?? '127.0.0.1';
const PORT = Number(process.env.CHRONOPOST_MOCK_PORT ?? 12114);
const PATH = '/recherchebt-ws-cxf/PointRelaisServiceWS';
const NS = 'http://cxf.rechercheBt.soap.chronopost.fr/';
const SHIPPING_PATH = '/shipping-cxf/ShippingServiceWS';
const TRACKING_PATH = '/tracking-cxf/TrackingServiceWS';
const SHIPPING_NS = 'http://cxf.shipping.soap.chronopost.fr/';
const TRACKING_NS = 'http://cxf.tracking.soap.chronopost.fr/';

const isoDay = (days) => new Date(Date.now() + days * 86_400_000).toISOString().slice(0, 10);

/** 3-day closure about six weeks ahead, never touching the 1st (French « 1er »). */
function futureClosure() {
  let offset = 45;
  while (isoDay(offset).endsWith('-01') || isoDay(offset + 2).endsWith('-01')) offset += 1;
  return [`${isoDay(offset)}T12:00:00+01:00`, `${isoDay(offset + 2)}T12:00:00+01:00`];
}

const week = (weekdays, saturday, sunday = []) =>
  Object.fromEntries([1, 2, 3, 4, 5, 6, 7].map((d) => [d, d <= 5 ? weekdays : d === 6 ? saturday : sunday]));

/** Returned in this order, so a sorted list proves that Gelyan sorts. */
function defaultFixtures() {
  return [
    {
      id: 'CHR303',
      nom: 'PRESSING CHARONNE PICKUP',
      adresse: ['57 RUE DE CHARONNE'],
      cp: '75011',
      ville: 'PARIS',
      lat: '48.8531000',
      lon: '2.3795000',
      type: 'COMMERCE',
      poids: 20000,
      distance: 1870,
      pmr: false,
      horaires: week([['08:30', '19:30']], [['09:00', '18:00']]),
      fermetures: [],
    },
    {
      id: '000101',
      nom: 'EPICERIE OBERKAMPF PICKUP',
      adresse: ['21 RUE OBERKAMPF', 'FOND DE COUR'],
      cp: '75011',
      ville: 'PARIS',
      lat: '48.8641000',
      lon: '2.3689000',
      type: 'COMMERCE',
      poids: 20000,
      distance: 280,
      pmr: true,
      horaires: week([['09:00', '12:30'], ['14:00', '19:00']], [['09:30', '18:00']]),
      fermetures: [futureClosure()],
    },
    {
      id: 'CHR202',
      nom: 'CONSIGNE PICKUP REPUBLIQUE',
      adresse: ['3 RUE DU FAUBOURG DU TEMPLE'],
      cp: '75011',
      ville: 'PARIS',
      lat: '48.8676000',
      lon: '2.3655000',
      type: 'CONSIGNE',
      poids: 15000,
      distance: 890,
      pmr: false,
      horaires: week([['00:00', '24:00']], [['00:00', '24:00']], [['00:00', '24:00']]),
      fermetures: [],
    },
    {
      id: 'CHR404',
      nom: 'PAPETERIE LOUVRE PICKUP',
      adresse: ['8 RUE DE L’ARBRE SEC'],
      cp: '75001',
      ville: 'PARIS',
      lat: '48.8590000',
      lon: '2.3437000',
      type: 'COMMERCE',
      poids: 20000,
      distance: 350,
      pmr: false,
      horaires: week([['10:00', '19:00']], [['10:00', '17:00']]),
      fermetures: [],
    },
  ];
}

const initialState = () => ({
  account: '10203040',
  password: '505152',
  productCode: 'T1',
  requireAccount: true,
  delayMs: 0,
  failStatus: null,
  truncate: false,
  blockCity: false,
  forceError: null,
  removedPointIds: new Set(),
  closedWeekPointIds: new Set(),
  lookupDelays: {},
  callCount: 0,
  searchCalls: 0,
  lookupCalls: 0,
  labelCalls: 0,
  cancelCalls: 0,
  calls: [],
  fixtures: defaultFixtures(),
  labelMode: 'success',
  labelDelayMs: 0,
  cancelMode: 'success',
  labelSequence: 0,
  issuedSkybills: new Map(),
});
let state = initialState();

const esc = (v) => String(v ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

function field(xml, tag) {
  const m = new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`).exec(xml);
  return m
    ? m[1]
        .replace(/&lt;/g, '<')
        .replace(/&gt;/g, '>')
        .replace(/&quot;/g, '"')
        .replace(/&apos;/g, "'")
        .replace(/&amp;/g, '&')
    : '';
}

function pdfTextBytes(text) {
  const bytes = [];
  for (const ch of String(text ?? '')) {
    const code = ch.codePointAt(0);
    let byte;
    if (code >= 0x20 && code <= 0x7e) byte = code;
    else if (code >= 0xa0 && code <= 0xff) byte = code;
    else if (ch === '’' || ch === '‘') byte = 0x27;
    else if (ch === '“' || ch === '”') byte = 0x22;
    else if (ch === '–' || ch === '—') byte = 0x2d;
    else byte = 0x3f;
    if (byte === 0x28 || byte === 0x29 || byte === 0x5c) bytes.push(0x5c);
    bytes.push(byte);
  }
  return Buffer.from(bytes);
}

/** Minimal single-page PDF marked « DÉMO », original Gelyan fixture bytes (never from a live carrier). */
function buildDemoPdf(carrierTitle, reference, parcel) {
  const lines = [
    [30, 'DÉMO'],
    [14, `${carrierTitle} — étiquette de démonstration`],
    [12, `Référence : ${reference}`],
    [12, `Colis synthétique : ${parcel}`],
    [10, 'Document de démonstration — aucune valeur contractuelle.'],
  ];
  const content = Buffer.concat(
    lines.flatMap(([size, text], index) => {
      const y = 780 - index * (size + 18);
      return [
        Buffer.from(`BT\n/F1 ${size} Tf\n72 ${y} Td\n(`, 'latin1'),
        pdfTextBytes(text),
        Buffer.from(') Tj\nET\n', 'latin1'),
      ];
    }),
  );
  const objects = [
    null,
    Buffer.from('<< /Type /Catalog /Pages 2 0 R >>', 'latin1'),
    Buffer.from(
      '<< /Type /Pages /Kids [4 0 R] /Count 1 /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> >>',
      'latin1',
    ),
    Buffer.from(
      '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
      'latin1',
    ),
    Buffer.from('<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>', 'latin1'),
    Buffer.concat([
      Buffer.from(`<< /Length ${content.length} >>\nstream\n`, 'latin1'),
      content,
      Buffer.from('\nendstream', 'latin1'),
    ]),
    Buffer.from('<< /Title (Gelyan demo label) /Producer (Gelyan) >>', 'latin1'),
  ];
  let pdf = Buffer.from('%PDF-1.5\n', 'latin1');
  const offsets = [0];
  for (let id = 1; id < objects.length; id += 1) {
    offsets[id] = pdf.length;
    pdf = Buffer.concat([
      pdf,
      Buffer.from(`${id} 0 obj\n`, 'latin1'),
      objects[id],
      Buffer.from('\nendobj\n', 'latin1'),
    ]);
  }
  const xrefStart = pdf.length;
  let xref = `xref\n0 ${objects.length}\n0000000000 65535 f \n`;
  for (let id = 1; id < objects.length; id += 1) {
    xref += `${String(offsets[id]).padStart(10, '0')} 00000 n \n`;
  }
  const trailer = `trailer\n<< /Size ${objects.length} /Root 1 0 R /Info 6 0 R >>\nstartxref\n${xrefStart}\n%%EOF\n`;
  return Buffer.concat([pdf, Buffer.from(xref + trailer, 'latin1')]);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function pointXml(pt) {
  const hours = Object.entries(pt.horaires)
    .map(
      ([jour, slots]) =>
        `<listeHoraireOuverture><horairesAsString>${slots.map((s) => s.join('-')).join(' ')}</horairesAsString><jour>${jour}</jour>${slots
          .map(([debut, fin]) => `<listeHoraireOuverture><debut>${debut}</debut><fin>${fin}</fin></listeHoraireOuverture>`)
          .join('')}</listeHoraireOuverture>`,
    )
    .join('');
  const closures = [...pt.fermetures];
  if (state.closedWeekPointIds.has(pt.id)) {
    closures.push([`${isoDay(-1)}T12:00:00+01:00`, `${isoDay(14)}T12:00:00+01:00`]);
  }
  return `<listePointRelais><accesPersonneMobiliteReduite>${pt.pmr}</accesPersonneMobiliteReduite><actif>true</actif>${pt.adresse
    .map((line, i) => `<adresse${i + 1}>${esc(line)}</adresse${i + 1}>`)
    .join('')}<codePays>FR</codePays><codePostal>${pt.cp}</codePostal><coordGeolocalisationLatitude>${pt.lat}</coordGeolocalisationLatitude><coordGeolocalisationLongitude>${pt.lon}</coordGeolocalisationLongitude><distanceEnMetre>${pt.distance}</distanceEnMetre><identifiant>${pt.id}</identifiant>${hours}${closures
    .map(
      ([from, to], i) =>
        `<listePeriodeFermeture><calendarDeDebut>${from}</calendarDeDebut><calendarDeFin>${to}</calendarDeFin><numero>${i + 1}</numero></listePeriodeFermeture>`,
    )
    .join('')}<localite>${esc(pt.ville)}</localite><nom>${esc(pt.nom)}</nom><poidsMaxi>${pt.poids}</poidsMaxi><typeDePoint>${pt.type}</typeDePoint></listePointRelais>`;
}

function answer(operation, code, message = '', points = []) {
  return `<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:${operation}Response xmlns:ns2="${NS}"><return><errorCode>${code}</errorCode>${
    message ? `<errorMessage>${esc(message)}</errorMessage>` : ''
  }${points.map(pointXml).join('')}<qualiteReponse>1</qualiteReponse></return></ns2:${operation}Response></soap:Body></soap:Envelope>`;
}

function fault(text, code = 'soap:Client') {
  return `<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>${code}</faultcode><faultstring>${esc(text)}</faultstring></soap:Fault></soap:Body></soap:Envelope>`;
}

async function readBody(req) {
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  return Buffer.concat(chunks).toString('utf8');
}

const sendJson = (res, status, body) => {
  res.writeHead(status, { 'content-type': 'application/json' });
  res.end(JSON.stringify(body));
};
const sendXml = (res, status, body) => {
  res.writeHead(status, { 'content-type': 'text/xml;charset=UTF-8' });
  res.end(state.truncate ? body.slice(0, Math.floor(body.length * 0.7)) : body);
};

function resolve(operation, xml) {
  const account = field(xml, 'accountNumber');
  const password = field(xml, 'password');
  if (state.forceError) return answer(operation, state.forceError.code, state.forceError.message);
  if (!account && !password && state.requireAccount) return answer(operation, 1, 'Numéro de compte obligatoire');
  if ((account || password) && (account !== state.account || password !== state.password)) {
    return answer(operation, 2, 'Compte ou mot de passe invalide');
  }
  const available = state.fixtures.filter((pt) => !state.removedPointIds.has(pt.id));
  if (operation === 'rechercheDetailPointChronopost') {
    return answer(operation, 0, '', available.filter((pt) => pt.id === field(xml, 'identifiant')));
  }
  const productCode = field(xml, 'productCode');
  if (productCode && productCode !== state.productCode) return answer(operation, 4, 'Produit non autorisé');
  const weight = Number(field(xml, 'weight'));
  const max = Number(field(xml, 'maxPointChronopost'));
  if (!Number.isInteger(weight) || weight < 1 || !/^\d{2}\/\d{2}\/\d{4}$/.test(field(xml, 'shippingDate')) || !(max >= 1 && max <= 20)) {
    return answer(operation, 3, 'Paramètre incorrect');
  }
  return answer(
    operation,
    0,
    '',
    available.filter((pt) => pt.cp === field(xml, 'zipCode') && field(xml, 'countryCode') === 'FR' && weight <= pt.poids).slice(0, max),
  );
}

async function handleSoap(req, res) {
  const xml = await readBody(req);
  const operation = /<(?:\w+:)(recherchePointChronopostInter|rechercheDetailPointChronopost)>/.exec(xml)?.[1];
  if (!operation) return sendXml(res, 500, fault('Unknown operation'));
  const isLookup = operation === 'rechercheDetailPointChronopost';
  const id = isLookup ? field(xml, 'identifiant') : undefined;
  state.callCount += 1;
  state[isLookup ? 'lookupCalls' : 'searchCalls'] += 1;
  state.calls.push(
    isLookup
      ? { kind: 'lookup', id }
      : {
          kind: 'search',
          country: field(xml, 'countryCode'),
          postcode: field(xml, 'zipCode'),
          weight: field(xml, 'weight'),
          withAccount: field(xml, 'accountNumber') !== '',
        },
  );
  const delay = Math.max(state.delayMs, (isLookup && state.lookupDelays[id]) || 0);
  if (delay > 0) await new Promise((done) => setTimeout(done, delay));
  // Like a firewall in front of the service: refuses any request that holds a city.
  if (state.blockCity && field(xml, 'city')) return sendXml(res, 403, '');
  if (state.failStatus) return sendXml(res, state.failStatus, '');
  return sendXml(res, 200, resolve(operation, xml));
}

function labelDelay(mode) {
  const configured = Math.max(0, Number(state.labelDelayMs) || 0);
  return mode === 'timeout' ? Math.max(7000, configured) : configured;
}

const sendLabelXml = (res, status, body, truncate = false) => {
  res.writeHead(status, { 'content-type': 'text/xml;charset=UTF-8' });
  res.end(truncate ? body.slice(0, Math.floor(body.length * 0.6)) : body);
};

function shippingResponse({ code, message = '', skybill = '', pdfBase64 = '' }) {
  const errorMessage = message ? `<errorMessage>${esc(message)}</errorMessage>` : '';
  const values =
    code === 0 && skybill && pdfBase64
      ? `<resultMultiParcelValue><pdfEtiquette>${pdfBase64}</pdfEtiquette><skybillNumber>${esc(skybill)}</skybillNumber></resultMultiParcelValue>`
      : '';
  return `<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:shippingMultiParcelV7Response xmlns:ns2="${SHIPPING_NS}"><return><errorCode>${code}</errorCode>${errorMessage}${values}</return></ns2:shippingMultiParcelV7Response></soap:Body></soap:Envelope>`;
}

function cancelResponse({ code, message = '' }) {
  const errorMessage = message ? `<errorMessage>${esc(message)}</errorMessage>` : '';
  return `<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><ns2:cancelSkybillResponse xmlns:ns2="${TRACKING_NS}"><return><errorCode>${code}</errorCode>${errorMessage}<statusCode>${code === 0 ? 0 : 1}</statusCode></return></ns2:cancelSkybillResponse></soap:Body></soap:Envelope>`;
}

function shippingShapeError(xml) {
  const required = [
    ['headerValue', 'accountNumber'],
    ['shipperValue', 'shipperZipCode'],
    ['customerValue', 'customerZipCode'],
    ['recipientValue', 'recipientZipCode'],
    ['recipientValue', 'recipientCity'],
    ['recipientValue', 'recipientCountry'],
    ['refValue', 'shipperRef'],
    ['refValue', 'idRelais'],
    ['skybillValue', 'productCode'],
    ['skybillValue', 'shipHour'],
    ['skybillValue', 'weight'],
    ['skybillValue', 'weightUnit'],
    ['skybillValue', 'height'],
    ['skybillValue', 'length'],
    ['skybillValue', 'width'],
    ['skybillParamsValue', 'mode'],
    ['skybillParamsValue', 'withReservation'],
  ];
  for (const [block, tag] of required) {
    if (!field(xml, tag) && !new RegExp(`<${tag}>[\\s\\S]*?</${tag}>`).test(xml)) {
      return `${block}.${tag}`;
    }
  }
  if (field(xml, 'numberOfParcel').trim() !== '1') return 'numberOfParcel';
  if (field(xml, 'shipperPreAlert').trim() !== '0') return 'shipperPreAlert';
  if (field(xml, 'customerPreAlert').trim() !== '0') return 'customerPreAlert';
  if (field(xml, 'recipientPreAlert').trim() !== '0') return 'recipientPreAlert';
  if (!field(xml, 'recipientName') && !field(xml, 'recipientContactName')) {
    return 'recipientName';
  }
  if (!field(xml, 'shipperName') && !field(xml, 'shipperContactName')) return 'shipperName';
  if (!field(xml, 'customerName') && !field(xml, 'customerContactName')) return 'customerName';
  return null;
}

async function handleShipping(req, res) {
  const xml = await readBody(req);
  state.labelCalls += 1;
  const delay = labelDelay(state.labelMode);
  if (delay > 0) await sleep(delay);
  if (state.labelMode === 'quota') {
    res.writeHead(429, { 'content-type': 'text/plain' });
    res.end('Simulated quota refusal');
    return;
  }
  if (state.labelMode === 'fault_server') {
    return sendLabelXml(res, 500, fault('Service indisponible', 'soap:Server'));
  }
  if (!/<(?:\w+:)?shippingMultiParcelV7\b/.test(xml) || !xml.includes(SHIPPING_NS)) {
    return sendLabelXml(res, 500, fault('Unknown operation'));
  }
  const account = field(xml, 'accountNumber').trim();
  const password = field(xml, 'password');
  if (state.labelMode === 'invalid_credentials') {
    return sendLabelXml(res, 500, fault('Compte ou mot de passe invalide'));
  }
  if (Number(account) !== Number(state.account) || password !== String(state.password)) {
    return sendLabelXml(res, 500, fault('Compte ou mot de passe invalide'));
  }
  const productCode = field(xml, 'productCode').trim();
  if (!productCode) {
    return sendLabelXml(res, 200, shippingResponse({ code: 99, message: 'Code produit manquant' }));
  }
  if (productCode !== state.productCode) {
    return sendLabelXml(
      res,
      200,
      shippingResponse({ code: 4, message: 'Produit non autorisé' }),
    );
  }
  const shapeError = shippingShapeError(xml);
  if (shapeError) {
    return sendLabelXml(
      res,
      200,
      shippingResponse({ code: 99, message: 'Requête invalide' }),
    );
  }
  const weightText = field(xml, 'weight').trim();
  const weight = Number(weightText);
  // The WSDL weight is a float in kilograms; Gelyan sends exact decimal kg (e.g. 1.5).
  if (!Number.isFinite(weight) || !(weight > 0) || weight > 20) {
    return sendLabelXml(res, 200, shippingResponse({ code: 10, message: 'Poids invalide' }));
  }
  const shipHour = Number.parseInt(field(xml, 'shipHour').trim(), 10);
  if (!Number.isInteger(shipHour) || shipHour < 0 || shipHour > 23) {
    return sendLabelXml(res, 200, shippingResponse({ code: 99, message: 'Heure invalide' }));
  }
  if (field(xml, 'weightUnit').trim() !== 'KG') {
    return sendLabelXml(res, 200, shippingResponse({ code: 10, message: 'Unité de poids invalide' }));
  }
  if (field(xml, 'mode').trim() !== 'PDF' || field(xml, 'withReservation').trim() !== '0') {
    return sendLabelXml(
      res,
      200,
      shippingResponse({ code: 99, message: 'Paramètres d’étiquette invalides' }),
    );
  }
  const idRelais = field(xml, 'idRelais').trim();
  if (!idRelais || !state.fixtures.some((pt) => pt.id === idRelais)) {
    return sendLabelXml(
      res,
      200,
      shippingResponse({ code: 11, message: 'Point relais inconnu' }),
    );
  }
  const shipperRef = field(xml, 'shipperRef').trim();
  if (state.labelMode === 'refuse_weight') {
    return sendLabelXml(res, 200, shippingResponse({ code: 10, message: 'Poids invalide' }));
  }
  if (state.labelMode === 'refuse_point') {
    return sendLabelXml(
      res,
      200,
      shippingResponse({ code: 11, message: 'Point relais indisponible' }),
    );
  }
  if (state.labelMode === 'carrier_refused') {
    return sendLabelXml(res, 200, shippingResponse({ code: 12, message: 'Expédition refusée' }));
  }
  state.labelSequence += 1;
  const skybill = `CR${String(900000000 + state.labelSequence)}FR`;
  state.issuedSkybills.set(skybill, { shipperRef });
  const pdf =
    state.labelMode === 'invalid_pdf'
      ? Buffer.from('GELAN MOCK INVALID PDF FIXTURE', 'latin1')
      : buildDemoPdf('Chronopost', shipperRef || 'GEL_LABEL', skybill);
  const body = shippingResponse({
    code: 0,
    skybill,
    pdfBase64: pdf.toString('base64'),
  });
  return sendLabelXml(res, 200, body, state.labelMode === 'truncate');
}

async function handleCancel(req, res) {
  const xml = await readBody(req);
  state.cancelCalls += 1;
  const delay = labelDelay(state.cancelMode);
  if (delay > 0) await sleep(delay);
  if (!/<(?:\w+:)?cancelSkybill\b/.test(xml) || !xml.includes(TRACKING_NS)) {
    return sendLabelXml(res, 500, fault('Unknown operation'));
  }
  if (state.cancelMode === 'invalid_credentials') {
    return sendLabelXml(res, 500, fault('Compte ou mot de passe invalide'));
  }
  if (state.cancelMode === 'fault_server') {
    return sendLabelXml(res, 500, fault('Service indisponible', 'soap:Server'));
  }
  const account = field(xml, 'accountNumber').trim();
  const password = field(xml, 'password');
  if (account !== String(state.account) || password !== String(state.password)) {
    return sendLabelXml(res, 500, fault('Compte ou mot de passe invalide'));
  }
  if (!field(xml, 'skybillNumber').trim()) {
    return sendLabelXml(res, 200, cancelResponse({ code: 99, message: 'Numéro de colis manquant' }));
  }
  if (field(xml, 'language').trim() !== 'fr-FR') {
    return sendLabelXml(res, 200, cancelResponse({ code: 99, message: 'Langue invalide' }));
  }
  if (state.cancelMode === 'refused') {
    return sendLabelXml(res, 200, cancelResponse({ code: 5, message: 'Annulation refusée' }));
  }
  return sendLabelXml(res, 200, cancelResponse({ code: 0 }));
}

const CONTROLS = {
  delayMs: 'number',
  truncate: 'boolean',
  blockCity: 'boolean',
  requireAccount: 'boolean',
  account: 'string',
  password: 'string',
  productCode: 'string',
  lookupDelays: 'object',
  labelMode: 'string',
  labelDelayMs: 'number',
  cancelMode: 'string',
};

const server = createServer(async (req, res) => {
  const { pathname } = new URL(req.url ?? '/', `http://${HOST}:${PORT}`);
  const route = `${req.method} ${pathname}`;
  if (route === 'GET /health') return sendJson(res, 200, { ok: true, mock: 'chronopost' });
  if (route === 'GET /__state') {
    const {
      account: _a,
      password: _p,
      fixtures,
      removedPointIds,
      closedWeekPointIds,
      issuedSkybills: _issued,
      labelSequence: _sequence,
      ...rest
    } = state;
    return sendJson(res, 200, {
      ...rest,
      removedPointIds: [...removedPointIds],
      closedWeekPointIds: [...closedWeekPointIds],
      fixtureClosures: Object.fromEntries(fixtures.map((pt) => [pt.id, pt.fermetures])),
    });
  }
  if (route === 'POST /__control') {
    const body = JSON.parse((await readBody(req)) || '{}');
    for (const [key, type] of Object.entries(CONTROLS)) if (typeof body[key] === type) state[key] = body[key];
    state.labelDelayMs = Math.max(0, Number(state.labelDelayMs) || 0);
    for (const key of ['failStatus', 'forceError']) if (body[key] !== undefined) state[key] = body[key];
    for (const key of ['removedPointIds', 'closedWeekPointIds']) {
      if (Array.isArray(body[key])) state[key] = new Set(body[key]);
    }
    return sendJson(res, 200, { ok: true });
  }
  if (route === 'POST /__reset') {
    state = initialState();
    return sendJson(res, 200, { ok: true });
  }
  if (route === `POST ${PATH}`) return handleSoap(req, res);
  if (route === `POST ${SHIPPING_PATH}`) return handleShipping(req, res);
  if (route === `POST ${TRACKING_PATH}`) return handleCancel(req, res);
  res.writeHead(404, { 'content-type': 'text/plain' });
  res.end('Not found');
});

server.listen(PORT, HOST, () =>
  console.log(
    `Chronopost mock listening on http://${HOST}:${PORT}${PATH} (search), ${SHIPPING_PATH} (shipping), ${TRACKING_PATH} (tracking)`,
  ),
);
