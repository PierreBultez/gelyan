#!/usr/bin/env node
/**
 * Local Mondial Relay API1 SOAP mock for E2E and manual tests (zero dependency, zero Docker).
 *
 * Implements `POST /Web_Services.asmx` (`WSI4_PointRelais_Recherche`) with original Gelyan XML
 * fixtures, strict uppercase MD5 `Security` verification, and deterministic fault injection:
 *
 *   GET  /health     200 {"ok":true,"mock":"mondial_relay"}
 *   GET  /__state    call counters and current fault-injection configuration
 *   POST /__control  update { delayMs, failStatus, forceStat, removedPointIds, closedWeekPointIds,
 *                             omitPoidsMaxi, pointStats, lookupDelays, enseigne, privateKey }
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
 */
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';

const HOST = process.env.MONDIAL_RELAY_MOCK_HOST ?? '127.0.0.1';
const PORT = Number(process.env.MONDIAL_RELAY_MOCK_PORT ?? 12113);
const DEFAULT_ENSEIGNE = process.env.MONDIAL_RELAY_MOCK_ENSEIGNE ?? 'BDTEST13';
const DEFAULT_PRIVATE_KEY = process.env.MONDIAL_RELAY_MOCK_PRIVATE_KEY ?? 'TestAPI1key';

const SOAP_NS = 'http://www.mondialrelay.fr/webservice/';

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
    calls: [],
    fixtures: defaultFixtures(),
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
    return sendJson(res, 200, { ok: true });
  }
  if (req.method === 'POST' && url.pathname === '/__reset') {
    state = makeInitialState();
    return sendJson(res, 200, { ok: true });
  }
  if (req.method === 'POST' && url.pathname === '/Web_Services.asmx') {
    return handleSoap(req, res);
  }
  res.writeHead(404, { 'content-type': 'text/plain' });
  res.end('Not found');
});

server.listen(PORT, HOST, () => {
  console.log(`Mondial Relay API1 mock listening on http://${HOST}:${PORT}/Web_Services.asmx`);
});
