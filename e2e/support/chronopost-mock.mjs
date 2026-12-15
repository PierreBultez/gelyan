#!/usr/bin/env node
/**
 * Local Chronopost `PointRelaisServiceWS` mock for E2E and manual tests (zero dependency).
 *
 * Answers `recherchePointChronopostInter` and `rechercheDetailPointChronopost` with original
 * Gelyan fixtures shaped after the public WSDL. The WSDL documents neither error numbers nor
 * message texts: those below are invented for the tests and prove nothing about the real service.
 *
 *   GET  /health     200 {"ok":true,"mock":"chronopost"}
 *   GET  /__state    call counters and current fault injection (never the received credentials)
 *   POST /__control  update { delayMs, failStatus, truncate, blockCity, forceError, requireAccount,
 *                             removedPointIds, closedWeekPointIds, lookupDelays,
 *                             account, password, productCode }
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
  calls: [],
  fixtures: defaultFixtures(),
});
let state = initialState();

const esc = (v) => String(v ?? '').replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');

function field(xml, tag) {
  const m = new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`).exec(xml);
  return m ? m[1].replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&') : '';
}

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

function fault(text) {
  return `<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"><soap:Body><soap:Fault><faultcode>soap:Client</faultcode><faultstring>${esc(text)}</faultstring></soap:Fault></soap:Body></soap:Envelope>`;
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

const CONTROLS = {
  delayMs: 'number',
  truncate: 'boolean',
  blockCity: 'boolean',
  requireAccount: 'boolean',
  account: 'string',
  password: 'string',
  productCode: 'string',
  lookupDelays: 'object',
};

const server = createServer(async (req, res) => {
  const { pathname } = new URL(req.url ?? '/', `http://${HOST}:${PORT}`);
  const route = `${req.method} ${pathname}`;
  if (route === 'GET /health') return sendJson(res, 200, { ok: true, mock: 'chronopost' });
  if (route === 'GET /__state') {
    const { account: _a, password: _p, fixtures, removedPointIds, closedWeekPointIds, ...rest } = state;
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
  res.writeHead(404, { 'content-type': 'text/plain' });
  res.end('Not found');
});

server.listen(PORT, HOST, () => console.log(`Chronopost mock listening on http://${HOST}:${PORT}${PATH}`));
