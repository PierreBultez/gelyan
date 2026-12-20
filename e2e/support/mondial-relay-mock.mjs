#!/usr/bin/env node
/**
 * Local Mondial Relay API1 SOAP mock for E2E and manual tests (zero dependency, zero Docker).
 *
 * Implements:
 *   POST /Web_Services.asmx          API1 `WSI4_PointRelais_Recherche` (P1.4b)
 *   POST /api/shipment               API2 `ShipmentCreationRequest` (P1.4h labels)
 *   GET  /etiquette/<shipment>.pdf   API2 label PDF fixture (P1.4h)
 *
 * API1 uses original Gelyan XML fixtures, strict uppercase MD5 `Security` verification and
 * deterministic fault injection:
 *
 *   GET  /health     200 {"ok":true,"mock":"mondial_relay"}
 *   GET  /__state    call counters and current fault-injection configuration
 *   POST /__control  update { delayMs, failStatus, forceStat, removedPointIds, closedWeekPointIds,
 *                             omitPoidsMaxi, pointStats, lookupDelays, enseigne, privateKey,
 *                             labelMode, labelDelayMs, labelHold }
 *
 * API2 labels use the server-injected demo credentials (never returned or logged) and inject:
 *   labelMode    success (default) | refuse_weight | refuse_point | carrier_refused |
 *                invalid_credentials | quota | timeout | truncate | invalid_pdf | slow
 *   labelDelayMs delay in ms (used by `slow`, and any mode; `timeout` waits at least 7000 ms)
 *   labelHold    explicit barrier for API2 label creation (`POST /api/shipment`): while true every
 *                creation call parks inside the handler (counted in `labelHeld`) until `labelHold`
 *                is set back to false. The label PDF fetch is not held. A test can therefore pin
 *                the single worker's in-flight call and prove an HTTP handler made no carrier call,
 *                without relying on a delay.
 * `/__state` includes `labelCalls`, `labelPdfCalls`, `labelHold`, `labelHeld` and `labelCallLog`
 * (one `{ orderNo, at, held }` entry per API2 creation call, in arrival order); `/__reset` clears
 * them and all modes.
 *
 * Lookups by id honour `Poids` like searches (a point that cannot take the parcel is not
 * returned), `omitPoidsMaxi` drops `<PoidsMaxi>` as the WSDL allows, and `pointStats`
 * (`{ "000202": "1" }`) sets a per-point `<STAT>`. The fixture closure of 000101 is always a
 * future period computed from today (never a fixed date that expires).
 *   POST /__reset    restore default fixtures, zero counters, clear faults
 *
 * Env:
 *   MONDIAL_RELAY_MOCK_HOST        (127.0.0.1)
 *   MONDIAL_RELAY_MOCK_PORT        (12113)
 *   MONDIAL_RELAY_MOCK_ENSEIGNE    (BDTEST13)
 *   MONDIAL_RELAY_MOCK_PRIVATE_KEY (TestAPI1key)
 *   MONDIAL_RELAY_MOCK_API2_LOGIN      (test-api2@gelyan.local)
 *   MONDIAL_RELAY_MOCK_API2_PASSWORD   (test-api2-password)
 *   MONDIAL_RELAY_MOCK_API2_CUSTOMER_ID (BDTEST13)
 */
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';

const HOST = process.env.MONDIAL_RELAY_MOCK_HOST ?? '127.0.0.1';
const PORT = Number(process.env.MONDIAL_RELAY_MOCK_PORT ?? 12113);
const DEFAULT_ENSEIGNE = process.env.MONDIAL_RELAY_MOCK_ENSEIGNE ?? 'BDTEST13';
const DEFAULT_PRIVATE_KEY = process.env.MONDIAL_RELAY_MOCK_PRIVATE_KEY ?? 'TestAPI1key';
const DEFAULT_API2_LOGIN = process.env.MONDIAL_RELAY_MOCK_API2_LOGIN ?? 'test-api2@gelyan.local';
const DEFAULT_API2_PASSWORD = process.env.MONDIAL_RELAY_MOCK_API2_PASSWORD ?? 'test-api2-password';
const DEFAULT_API2_CUSTOMER_ID = process.env.MONDIAL_RELAY_MOCK_API2_CUSTOMER_ID ?? 'BDTEST13';

const SOAP_NS = 'http://www.mondialrelay.fr/webservice/';
const API2_REQUEST_NS = 'http://www.example.org/Request';
const API2_RESPONSE_NS = 'http://www.example.org/Response';

/** `YYYY-MM-DD` of today + `days` (UTC calendar). */
function isoDay(days) {
  return new Date(Date.now() + days * 24 * 3600 * 1000).toISOString().slice(0, 10);
}

/**
 * A 3-day closure starting ~6 weeks ahead (outside the 7-day refusal window, so the point stays
 * selectable) that never starts or ends on the 1st (French « 1er » ordinal kept out of the tests).
 */
function futureClosure() {
  let offset = 45;
  while (isoDay(offset).endsWith('-01') || isoDay(offset + 2).endsWith('-01')) offset += 1;
  return { debut: `${isoDay(offset)}T00:00:00`, fin: `${isoDay(offset + 2)}T00:00:00` };
}

/** Original Gelyan fixture catalog (never captured from a live carrier). */
function defaultFixtures() {
  return [
    {
      num: '000101',
      name: 'LIBRAIRIE VOLTAIRE RELAIS',
      adr2: 'ANGLE RUE OBERKAMPF',
      adr3: '14 BOULEVARD VOLTAIRE',
      adr4: '',
      cp: '75011',
      ville: 'PARIS',
      pays: 'FR',
      lat: '48,8610000',
      lon: '2,3701000',
      typeActivite: '5942',
      poidsMaxi: 25000,
      distance: 320,
      info: 'ACCES PMR',
      horaires: {
        Lundi: ['0900', '1230', '1400', '1900'],
        Mardi: ['0900', '1230', '1400', '1900'],
        Mercredi: ['0900', '1230', '1400', '1900'],
        Jeudi: ['0900', '1230', '1400', '1900'],
        Vendredi: ['0900', '1230', '1400', '1900'],
        Samedi: ['0930', '1800', '0000', '0000'],
        Dimanche: ['0000', '0000', '0000', '0000'],
      },
      closures: [futureClosure()],
    },
    {
      num: '000202',
      name: 'LOCKER PARMENTIER 24/7',
      adr2: '',
      adr3: '88 AVENUE PARMENTIER',
      adr4: '',
      cp: '75011',
      ville: 'PARIS',
      pays: 'FR',
      lat: '48,8654321',
      lon: '2,3745678',
      typeActivite: 'APM',
      poidsMaxi: 15000,
      distance: 950,
      info: 'ACCES PMR',
      horaires: {
        Lundi: ['0000', '2400', '0000', '0000'],
        Mardi: ['0000', '2400', '0000', '0000'],
        Mercredi: ['0000', '2400', '0000', '0000'],
        Jeudi: ['0000', '2400', '0000', '0000'],
        Vendredi: ['0000', '2400', '0000', '0000'],
        Samedi: ['0000', '2400', '0000', '0000'],
        Dimanche: ['0000', '2400', '0000', '0000'],
      },
      closures: [],
    },
    {
      num: '000303',
      name: 'ATELIER ROQUETTE COLIS',
      adr2: '',
      adr3: '112 RUE DE LA ROQUETTE',
      adr4: '',
      cp: '75011',
      ville: 'PARIS',
      pays: 'FR',
      lat: '48,8578000',
      lon: '2,3812000',
      typeActivite: '5999',
      poidsMaxi: 25000,
      distance: 2380,
      info: '',
      horaires: {
        Lundi: ['1000', '1930', '0000', '0000'],
        Mardi: ['1000', '1930', '0000', '0000'],
        Mercredi: ['1000', '1930', '0000', '0000'],
        Jeudi: ['1000', '1930', '0000', '0000'],
        Vendredi: ['1000', '1930', '0000', '0000'],
        Samedi: ['1000', '1700', '0000', '0000'],
        Dimanche: ['0000', '0000', '0000', '0000'],
      },
      closures: [],
    },
    {
      num: '000404',
      name: 'RELAIS RIVOLI CENTRE',
      adr2: '',
      adr3: '24 RUE DE RIVOLI',
      adr4: '',
      cp: '75001',
      ville: 'PARIS',
      pays: 'FR',
      lat: '48,8566000',
      lon: '2,3522000',
      typeActivite: '5942',
      poidsMaxi: 25000,
      distance: 410,
      info: 'ACCES PMR',
      horaires: {
        Lundi: ['0900', '1900', '0000', '0000'],
        Mardi: ['0900', '1900', '0000', '0000'],
        Mercredi: ['0900', '1900', '0000', '0000'],
        Jeudi: ['0900', '1900', '0000', '0000'],
        Vendredi: ['0900', '1900', '0000', '0000'],
        Samedi: ['1000', '1800', '0000', '0000'],
        Dimanche: ['0000', '0000', '0000', '0000'],
      },
      closures: [],
    },
    {
      num: '000505',
      name: 'PRESSE GRAND-PLACE BRUXELLES',
      adr2: '',
      adr3: '18 RUE DU MARCHE AUX HERBES',
      adr4: '',
      cp: '1000',
      ville: 'BRUXELLES',
      pays: 'BE',
      lat: '50,8476000',
      lon: '4,3536000',
      typeActivite: '5994',
      poidsMaxi: 25000,
      distance: 450,
      info: 'ACCES PMR',
      horaires: {
        Lundi: ['0830', '1830', '0000', '0000'],
        Mardi: ['0830', '1830', '0000', '0000'],
        Mercredi: ['0830', '1830', '0000', '0000'],
        Jeudi: ['0830', '1830', '0000', '0000'],
        Vendredi: ['0830', '1830', '0000', '0000'],
        Samedi: ['0900', '1700', '0000', '0000'],
        Dimanche: ['0000', '0000', '0000', '0000'],
      },
      closures: [],
    },
    {
      num: '000606',
      name: 'KIOSQUE GARE LUXEMBOURG',
      adr2: '',
      adr3: '10 AVENUE DE LA LIBERTE',
      adr4: '',
      cp: '1111',
      ville: 'LUXEMBOURG',
      pays: 'LU',
      lat: '49,6050000',
      lon: '6,1310000',
      typeActivite: '5994',
      poidsMaxi: 25000,
      distance: 620,
      info: '',
      horaires: {
        Lundi: ['0800', '1800', '0000', '0000'],
        Mardi: ['0800', '1800', '0000', '0000'],
        Mercredi: ['0800', '1800', '0000', '0000'],
        Jeudi: ['0800', '1800', '0000', '0000'],
        Vendredi: ['0800', '1800', '0000', '0000'],
        Samedi: ['0900', '1600', '0000', '0000'],
        Dimanche: ['0000', '0000', '0000', '0000'],
      },
      closures: [],
    },
  ];
}

let state = makeInitialState();

function makeInitialState() {
  return {
    enseigne: DEFAULT_ENSEIGNE,
    privateKey: DEFAULT_PRIVATE_KEY,
    delayMs: 0,
    failStatus: null,
    forceStat: null,
    removedPointIds: new Set(),
    closedWeekPointIds: new Set(),
    omitPoidsMaxi: false,
    pointStats: {},
    // `{ "000303": 2000 }`: delay (ms) of lookups by id for these points only.
    lookupDelays: {},
    callCount: 0,
    searchCalls: 0,
    lookupCalls: 0,
    labelCalls: 0,
    labelPdfCalls: 0,
    labelHold: false,
    labelHeld: 0,
    labelCallLog: [],
    labelWaiters: [],
    calls: [],
    fixtures: defaultFixtures(),
    labelMode: 'success',
    labelDelayMs: 0,
    api2Login: DEFAULT_API2_LOGIN,
    api2Password: DEFAULT_API2_PASSWORD,
    api2CustomerId: DEFAULT_API2_CUSTOMER_ID,
    labelSequence: 0,
    issuedShipments: new Map(),
  };
}

const escapeXml = (s) =>
  String(s ?? '').replace(/[&<>"']/g, (c) => ({
    '&': '&amp;',
    '<': '&lt;',
    '>': '&gt;',
    '"': '&quot;',
    "'": '&apos;',
  })[c]);

function extractTag(xml, tag) {
  const re = new RegExp(`<(?:[a-zA-Z0-9_]+:)?${tag}(?:\\s[^>]*)?>([\\s\\S]*?)<\\/(?:[a-zA-Z0-9_]+:)?${tag}>`);
  const m = re.exec(xml);
  if (!m) return '';
  return m[1]
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');
}

function md5Upper(input) {
  return createHash('md5').update(input, 'utf8').digest('hex').toUpperCase();
}

const decodeXml = (value) =>
  String(value ?? '')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'")
    .replace(/&amp;/g, '&');

function extractAttr(xml, tag, attr) {
  const re = new RegExp(`<${tag}\\b[^>]*\\b${attr}="([^"]*)"`);
  const m = re.exec(xml);
  return m ? decodeXml(m[1]) : '';
}

function extractBlock(xml, tag) {
  const re = new RegExp(`<${tag}\\b[^>]*>([\\s\\S]*?)<\\/${tag}>`);
  const m = re.exec(xml);
  return m ? m[1] : '';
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

/**
 * Minimal single-page PDF marked « DÉMO », built as original Gelyan fixture bytes. It is only
 * used by the local mock; no content comes from a live carrier.
 */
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

function renderPointXml(pt) {
  const days = ['Lundi', 'Mardi', 'Mercredi', 'Jeudi', 'Vendredi', 'Samedi', 'Dimanche'];
  const horairesXml = days
    .map((day) => {
      const slots = pt.horaires[day] ?? ['0000', '0000', '0000', '0000'];
      return `<Horaires_${day}>${slots.map((s) => `<string>${escapeXml(s)}</string>`).join('')}</Horaires_${day}>`;
    })
    .join('');

  const closures = [...pt.closures];
  if (state.closedWeekPointIds.has(pt.num)) {
    const start = new Date(Date.now() - 24 * 3600 * 1000).toISOString().slice(0, 10);
    const end = new Date(Date.now() + 14 * 24 * 3600 * 1000).toISOString().slice(0, 10);
    closures.push({ debut: `${start}T00:00:00`, fin: `${end}T00:00:00` });
  }
  const dispoXml = closures.length
    ? `<Informations_Dispo>${closures
        .map((c) => `<Periode><Debut>${escapeXml(c.debut)}</Debut><Fin>${escapeXml(c.fin)}</Fin></Periode>`)
        .join('')}</Informations_Dispo>`
    : '<Informations_Dispo/>';

  return `<PointRelais_Details>
    <STAT>${escapeXml(state.pointStats[pt.num] ?? '0')}</STAT>
    <Num>${escapeXml(pt.num)}</Num>
    <LgAdr1>${escapeXml(pt.name)}</LgAdr1>
    <LgAdr2>${escapeXml(pt.adr2)}</LgAdr2>
    <LgAdr3>${escapeXml(pt.adr3)}</LgAdr3>
    <LgAdr4>${escapeXml(pt.adr4)}</LgAdr4>
    <CP>${escapeXml(pt.cp)}</CP>
    <Ville>${escapeXml(pt.ville)}</Ville>
    <Pays>${escapeXml(pt.pays)}</Pays>
    <Latitude>${escapeXml(pt.lat)}</Latitude>
    <Longitude>${escapeXml(pt.lon)}</Longitude>
    <TypeActivite>${escapeXml(pt.typeActivite)}</TypeActivite>
    ${state.omitPoidsMaxi ? '' : `<PoidsMaxi>${escapeXml(pt.poidsMaxi)}</PoidsMaxi>`}
    <Distance>${escapeXml(pt.distance)}</Distance>
    <Information>${escapeXml(pt.info)}</Information>
    ${horairesXml}
    ${dispoXml}
  </PointRelais_Details>`;
}

function soapResponse(stat, points = []) {
  const listXml = points.length
    ? `<PointsRelais>${points.map(renderPointXml).join('')}</PointsRelais>`
    : '<PointsRelais/>';
  return `<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/">
  <soap:Body>
    <WSI4_PointRelais_RechercheResponse xmlns="${SOAP_NS}">
      <WSI4_PointRelais_RechercheResult>
        <STAT>${escapeXml(stat)}</STAT>
        ${listXml}
      </WSI4_PointRelais_RechercheResult>
    </WSI4_PointRelais_RechercheResponse>
  </soap:Body>
</soap:Envelope>`;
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
  res.writeHead(status, { 'content-type': 'text/xml; charset=utf-8' });
  res.end(body);
};

async function handleSoap(req, res) {
  const xml = await readBody(req);
  state.callCount += 1;

  if (state.delayMs > 0) {
    await new Promise((resolve) => setTimeout(resolve, state.delayMs));
  }
  if (state.failStatus) {
    res.writeHead(state.failStatus, { 'content-type': 'text/plain' });
    res.end('Simulated upstream carrier failure');
    return;
  }

  const fields = {
    Enseigne: extractTag(xml, 'Enseigne'),
    Pays: extractTag(xml, 'Pays').toUpperCase(),
    NumPointRelais: extractTag(xml, 'NumPointRelais').trim(),
    Ville: extractTag(xml, 'Ville'),
    CP: extractTag(xml, 'CP').trim().toUpperCase(),
    Latitude: extractTag(xml, 'Latitude'),
    Longitude: extractTag(xml, 'Longitude'),
    Taille: extractTag(xml, 'Taille'),
    Poids: extractTag(xml, 'Poids').trim(),
    Action: extractTag(xml, 'Action').trim(),
    DelaiEnvoi: extractTag(xml, 'DelaiEnvoi'),
    RayonRecherche: extractTag(xml, 'RayonRecherche'),
    TypeActivite: extractTag(xml, 'TypeActivite'),
    NACE: extractTag(xml, 'NACE'),
    NombreResultats: extractTag(xml, 'NombreResultats'),
    Security: extractTag(xml, 'Security').trim(),
  };

  const isLookup = fields.NumPointRelais.length > 0;
  const lookupDelay = isLookup ? Number(state.lookupDelays[fields.NumPointRelais] ?? 0) : 0;
  if (lookupDelay > 0) {
    await new Promise((resolve) => setTimeout(resolve, lookupDelay));
  }
  if (isLookup) state.lookupCalls += 1;
  else state.searchCalls += 1;
  state.calls.push({
    kind: isLookup ? 'lookup' : 'search',
    country: fields.Pays,
    postcode: fields.CP,
    pointId: fields.NumPointRelais || null,
    action: fields.Action,
    poids: fields.Poids,
    at: new Date().toISOString(),
  });
  if (state.calls.length > 200) state.calls.shift();

  if (state.forceStat) {
    sendXml(res, 200, soapResponse(state.forceStat));
    return;
  }

  if (fields.Enseigne !== state.enseigne) {
    sendXml(res, 200, soapResponse('1'));
    return;
  }

  const expectedConcat =
    fields.Enseigne +
    fields.Pays +
    fields.NumPointRelais +
    fields.Ville +
    fields.CP +
    fields.Latitude +
    fields.Longitude +
    fields.Taille +
    fields.Poids +
    fields.Action +
    fields.DelaiEnvoi +
    fields.RayonRecherche +
    fields.TypeActivite +
    fields.NACE +
    fields.NombreResultats +
    state.privateKey;
  const expectedSig = md5Upper(expectedConcat);
  if (fields.Security !== expectedSig) {
    sendXml(res, 200, soapResponse('97'));
    return;
  }

  const weightGrams = fields.Poids ? Number.parseInt(fields.Poids, 10) : 0;

  if (isLookup) {
    if (state.removedPointIds.has(fields.NumPointRelais)) {
      sendXml(res, 200, soapResponse('70'));
      return;
    }
    const found = state.fixtures.find(
      (pt) => pt.num === fields.NumPointRelais && pt.pays === fields.Pays,
    );
    if (!found) {
      sendXml(res, 200, soapResponse('70'));
      return;
    }
    if (weightGrams && weightGrams > found.poidsMaxi) {
      // The point exists but cannot take this parcel: not returned, like a weighted search.
      sendXml(res, 200, soapResponse('0', []));
      return;
    }
    sendXml(res, 200, soapResponse('0', [found]));
    return;
  }

  const maxRes = Math.min(20, Math.max(1, Number.parseInt(fields.NombreResultats || '10', 10) || 10));
  const matches = state.fixtures
    .filter((pt) => !state.removedPointIds.has(pt.num))
    .filter((pt) => pt.pays === fields.Pays && pt.cp === fields.CP)
    .filter((pt) => !weightGrams || weightGrams <= pt.poidsMaxi)
    .slice(0, maxRes);

  sendXml(res, 200, soapResponse('0', matches));
}

function api2ErrorXml(code, level, message) {
  return `<?xml version="1.0" encoding="utf-8"?>
<ShipmentCreationResponse xmlns="${API2_RESPONSE_NS}">
  <StatusList><Status Code="${code}" Level="${escapeXml(level)}" Message="${escapeXml(message)}" /></StatusList>
</ShipmentCreationResponse>`;
}

function api2SuccessXml(host, shipment, format, warnings = []) {
  const statuses = warnings.length
    ? `<StatusList>${warnings
        .map(
          (w) =>
            `<Status Code="${w.code}" Level="${escapeXml(w.level)}" Message="${escapeXml(w.message)}" />`,
        )
        .join('')}</StatusList>`
    : '<StatusList />';
  return `<?xml version="1.0" encoding="utf-8"?>
<ShipmentCreationResponse xmlns="${API2_RESPONSE_NS}">
  <OutputOptions><OutputFormat>${escapeXml(format || 'A4')}</OutputFormat><OutputType>PdfUrl</OutputType></OutputOptions>
  <ShipmentsList>
    <Shipment ShipmentNumber="${shipment}">
      <LabelList><Label><Output>http://${escapeXml(host)}/etiquette/${shipment}.pdf</Output></Label></LabelList>
    </Shipment>
  </ShipmentsList>
  ${statuses}
</ShipmentCreationResponse>`;
}

function api2LabelDelay() {
  const configured = Math.max(0, Number(state.labelDelayMs) || 0);
  return state.labelMode === 'timeout' ? Math.max(7000, configured) : configured;
}

/** Resolve every API2 label creation parked at the explicit `labelHold` barrier. */
function releaseLabelWaiters(target) {
  for (const resolve of target.labelWaiters.splice(0)) resolve();
}

/** Arm or release the explicit label creation barrier (`labelHold`). */
function setLabelHold(hold) {
  state.labelHold = hold;
  if (!hold) releaseLabelWaiters(state);
}

function validateApi2Address(block, missingCode) {
  const street = extractTag(block, 'Streetname').trim();
  const country = extractTag(block, 'CountryCode').trim();
  const postcode = extractTag(block, 'PostCode').trim();
  const city = extractTag(block, 'City').trim();
  const first = extractTag(block, 'Firstname').trim();
  const last = extractTag(block, 'Lastname').trim();
  const add1 = extractTag(block, 'AddressAdd1').trim();
  if (!first && !last && !add1) {
    return { code: missingCode, level: 'Error', message: 'Missing sender/recipient name' };
  }
  if (!street) return { code: 10040, level: 'Error', message: 'Missing street name' };
  if (!/^[A-Z]{2}$/.test(country)) {
    return { code: 10042, level: 'Error', message: 'Invalid country code' };
  }
  if (!postcode) return { code: 10045, level: 'Error', message: 'Missing postcode' };
  if (!city) return { code: 10047, level: 'Error', message: 'Missing city' };
  return null;
}

async function handleApi2Shipment(req, res, host) {
  const xml = await readBody(req);
  // One log entry per API2 label creation call, in arrival order. `held` marks a call parked at
  // the explicit `labelHold` barrier, so a test can tell the worker's pinned in-flight call from
  // any call that would arrive later (for example a synchronous carrier call from an HTTP handler).
  const call = {
    orderNo: extractTag(xml, 'OrderNo').trim(),
    at: new Date().toISOString(),
    held: false,
  };
  state.labelCalls += 1;
  state.labelCallLog.push(call);
  if (state.labelHold) {
    call.held = true;
    const barrierState = state;
    barrierState.labelHeld += 1;
    await new Promise((resolve) => barrierState.labelWaiters.push(resolve));
    barrierState.labelHeld -= 1;
  }
  const delay = api2LabelDelay();
  if (delay > 0) await sleep(delay);
  if (state.labelMode === 'quota') {
    res.writeHead(429, { 'content-type': 'text/plain' });
    res.end('Simulated quota refusal');
    return;
  }
  if (!/<ShipmentCreationRequest\b/.test(xml) || !xml.includes(API2_REQUEST_NS)) {
    sendXml(res, 200, api2ErrorXml(99998, 'Error', 'Not a ShipmentCreationRequest fixture'));
    return;
  }
  if (state.labelMode === 'invalid_credentials') {
    sendXml(res, 200, api2ErrorXml(10001, 'Critical Error', 'Invalid user and/or password'));
    return;
  }
  const login = extractTag(xml, 'Login').trim();
  const password = extractTag(xml, 'Password');
  const customerId = extractTag(xml, 'CustomerId').trim();
  if (login !== state.api2Login || password !== state.api2Password) {
    sendXml(res, 200, api2ErrorXml(10001, 'Critical Error', 'Invalid user and/or password'));
    return;
  }
  if (customerId !== state.api2CustomerId) {
    sendXml(res, 200, api2ErrorXml(10005, 'Critical Error', 'Unknown customer Id'));
    return;
  }
  if (extractTag(xml, 'Culture').trim() !== 'fr-FR') {
    sendXml(res, 200, api2ErrorXml(10003, 'Critical Error', 'Unknown culture'));
    return;
  }
  if (extractTag(xml, 'VersionAPI').trim() !== '1.0') {
    sendXml(res, 200, api2ErrorXml(10004, 'Critical Error', 'Unknown VersionAPI'));
    return;
  }
  const outputType = extractTag(xml, 'OutputType').trim();
  const outputFormat = extractTag(xml, 'OutputFormat').trim();
  if (outputType !== 'PdfUrl') {
    sendXml(res, 200, api2ErrorXml(10010, 'Error', 'Invalid output type'));
    return;
  }
  if (!['A4', 'A5', '10x15'].includes(outputFormat)) {
    sendXml(res, 200, api2ErrorXml(10010, 'Error', 'Invalid output format'));
    return;
  }
  const orderNo = extractTag(xml, 'OrderNo').trim();
  const warnings = [];
  if (!/^[0-9A-Z_-]{1,15}$/.test(orderNo)) {
    warnings.push({ code: 10014, level: 'Warning', message: 'Invalid order number' });
  }
  const parcelCount = extractTag(xml, 'ParcelCount').trim();
  if (!parcelCount) {
    sendXml(res, 200, api2ErrorXml(10016, 'Error', 'No parcel count'));
    return;
  }
  if (parcelCount !== '1') {
    sendXml(res, 200, api2ErrorXml(10017, 'Error', 'Invalid parcel count'));
    return;
  }
  const deliveryMode = extractAttr(xml, 'DeliveryMode', 'Mode').trim();
  const location = extractAttr(xml, 'DeliveryMode', 'Location').trim();
  if (!deliveryMode) {
    sendXml(res, 200, api2ErrorXml(10023, 'Error', 'No delivery mode'));
    return;
  }
  if (!['24R', '24L'].includes(deliveryMode)) {
    sendXml(res, 200, api2ErrorXml(10024, 'Error', 'Invalid delivery mode'));
    return;
  }
  if (!location || !state.fixtures.some((pt) => pt.num === location)) {
    sendXml(res, 200, api2ErrorXml(10071, 'Error', 'Collection location not found'));
    return;
  }
  const collectionMode = extractAttr(xml, 'CollectionMode', 'Mode').trim();
  if (!collectionMode) {
    sendXml(res, 200, api2ErrorXml(10026, 'Error', 'No collection mode'));
    return;
  }
  if (collectionMode !== 'CCC') {
    sendXml(res, 200, api2ErrorXml(10027, 'Error', 'Invalid collection mode'));
    return;
  }
  const weightRaw = extractAttr(xml, 'Weight', 'Value').trim();
  const weightUnit = extractAttr(xml, 'Weight', 'Unit').trim();
  if (!weightRaw) {
    sendXml(res, 200, api2ErrorXml(10033, 'Error', 'No weight'));
    return;
  }
  const weight = Number.parseInt(weightRaw, 10);
  const ceiling = deliveryMode === '24L' ? 30000 : 25000;
  if (!Number.isInteger(weight) || weightUnit !== 'gr' || weight < 10 || weight > ceiling) {
    sendXml(res, 200, api2ErrorXml(10034, 'Error', 'Invalid weight'));
    return;
  }
  const senderBlock = extractBlock(xml, 'Sender');
  const recipientBlock = extractBlock(xml, 'Recipient');
  if (!senderBlock) {
    sendXml(res, 200, api2ErrorXml(10012, 'Error', 'No sender information'));
    return;
  }
  if (!recipientBlock) {
    sendXml(res, 200, api2ErrorXml(10013, 'Error', 'No receiver information'));
    return;
  }
  for (const [block, missingCode] of [
    [senderBlock, 10012],
    [recipientBlock, 10013],
  ]) {
    const problem = validateApi2Address(block, missingCode);
    if (problem) {
      sendXml(res, 200, api2ErrorXml(problem.code, problem.level, problem.message));
      return;
    }
  }
  if (state.labelMode === 'refuse_weight') {
    sendXml(res, 200, api2ErrorXml(10034, 'Error', 'Invalid weight'));
    return;
  }
  if (state.labelMode === 'refuse_point') {
    sendXml(res, 200, api2ErrorXml(10073, 'Error', 'Location not allowed for this shipment'));
    return;
  }
  if (state.labelMode === 'carrier_refused') {
    sendXml(res, 200, api2ErrorXml(10060, 'Error', 'Label could not be generated'));
    return;
  }
  state.labelSequence += 1;
  const shipment = String(90000000 + state.labelSequence);
  state.issuedShipments.set(shipment, { orderNo, format: outputFormat });
  const body = api2SuccessXml(host, shipment, outputFormat, warnings);
  if (state.labelMode === 'truncate') {
    res.writeHead(200, { 'content-type': 'text/xml; charset=utf-8' });
    res.end(body.slice(0, Math.floor(body.length * 0.55)));
    return;
  }
  sendXml(res, 200, body);
}

async function handleApi2Pdf(req, res, url) {
  const match = /^\/etiquette\/([0-9A-Za-z_-]+)\.pdf$/.exec(url.pathname);
  if (!match) {
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('Not found');
    return;
  }
  state.labelPdfCalls += 1;
  const delay = api2LabelDelay();
  if (delay > 0) await sleep(delay);
  if (state.labelMode === 'quota') {
    res.writeHead(429, { 'content-type': 'text/plain' });
    res.end('Simulated quota refusal');
    return;
  }
  const shipment = match[1];
  const issued = state.issuedShipments.get(shipment);
  if (!issued) {
    res.writeHead(404, { 'content-type': 'text/plain' });
    res.end('Unknown shipment');
    return;
  }
  if (state.labelMode === 'invalid_pdf') {
    const bad = Buffer.from('GELAN MOCK INVALID PDF FIXTURE', 'latin1');
    res.writeHead(200, { 'content-type': 'application/pdf', 'content-length': bad.length });
    res.end(bad);
    return;
  }
  const pdf = buildDemoPdf('Mondial Relay', issued.orderNo, shipment);
  res.writeHead(200, { 'content-type': 'application/pdf', 'content-length': pdf.length });
  res.end(pdf);
}

const server = createServer(async (req, res) => {
  const url = new URL(req.url ?? '/', `http://${HOST}:${PORT}`);
  if (req.method === 'GET' && url.pathname === '/health') {
    return sendJson(res, 200, { ok: true, mock: 'mondial_relay' });
  }
  if (req.method === 'GET' && url.pathname === '/__state') {
    return sendJson(res, 200, {
      callCount: state.callCount,
      searchCalls: state.searchCalls,
      lookupCalls: state.lookupCalls,
      labelCalls: state.labelCalls,
      labelPdfCalls: state.labelPdfCalls,
      labelHold: state.labelHold,
      labelHeld: state.labelHeld,
      labelCallLog: state.labelCallLog.map((call) => ({ ...call })),
      labelMode: state.labelMode,
      labelDelayMs: state.labelDelayMs,
      delayMs: state.delayMs,
      failStatus: state.failStatus,
      forceStat: state.forceStat,
      removedPointIds: [...state.removedPointIds],
      closedWeekPointIds: [...state.closedWeekPointIds],
      omitPoidsMaxi: state.omitPoidsMaxi,
      pointStats: state.pointStats,
      lookupDelays: state.lookupDelays,
      fixtureClosures: Object.fromEntries(state.fixtures.map((pt) => [pt.num, pt.closures])),
      calls: state.calls,
    });
  }
  if (req.method === 'POST' && url.pathname === '/__control') {
    const raw = await readBody(req);
    const body = raw ? JSON.parse(raw) : {};
    if (typeof body.delayMs === 'number') state.delayMs = Math.max(0, body.delayMs);
    if (body.failStatus !== undefined) state.failStatus = body.failStatus;
    if (body.forceStat !== undefined) state.forceStat = body.forceStat;
    if (Array.isArray(body.removedPointIds)) state.removedPointIds = new Set(body.removedPointIds);
    if (Array.isArray(body.closedWeekPointIds))
      state.closedWeekPointIds = new Set(body.closedWeekPointIds);
    if (typeof body.omitPoidsMaxi === 'boolean') state.omitPoidsMaxi = body.omitPoidsMaxi;
    if (body.pointStats && typeof body.pointStats === 'object') state.pointStats = { ...body.pointStats };
    if (body.lookupDelays && typeof body.lookupDelays === 'object')
      state.lookupDelays = { ...body.lookupDelays };
    if (typeof body.enseigne === 'string') state.enseigne = body.enseigne;
    if (typeof body.privateKey === 'string') state.privateKey = body.privateKey;
    if (typeof body.labelMode === 'string') state.labelMode = body.labelMode;
    if (typeof body.labelDelayMs === 'number') {
      state.labelDelayMs = Math.max(0, body.labelDelayMs);
    }
    if (typeof body.labelHold === 'boolean') setLabelHold(body.labelHold);
    return sendJson(res, 200, { ok: true });
  }
  if (req.method === 'POST' && url.pathname === '/__reset') {
    releaseLabelWaiters(state);
    state = makeInitialState();
    return sendJson(res, 200, { ok: true });
  }
  if (req.method === 'POST' && url.pathname === '/Web_Services.asmx') {
    return handleSoap(req, res);
  }
  if (req.method === 'POST' && url.pathname === '/api/shipment') {
    const host = req.headers.host || `${HOST}:${PORT}`;
    return handleApi2Shipment(req, res, host);
  }
  if (req.method === 'GET' && url.pathname.startsWith('/etiquette/')) {
    return handleApi2Pdf(req, res, url);
  }
  res.writeHead(404, { 'content-type': 'text/plain' });
  res.end('Not found');
});

server.listen(PORT, HOST, () => {
  console.log(
    `Mondial Relay mock listening on http://${HOST}:${PORT} (API1 /Web_Services.asmx, API2 /api/shipment, PDF /etiquette/<shipment>.pdf)`,
  );
});
