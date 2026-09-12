import http from 'k6/http';
import { check, sleep } from 'k6';
import { Rate, Trend, Counter } from 'k6/metrics';

// ── Metrics ──────────────────────────────────────────────────────────
const orderRate = new Rate('order_success_rate');
const browseLat = new Trend('browse_latency_ms');
const orderLat = new Trend('order_latency_ms');
const errorCount = new Counter('server_errors');

// ── Configuration ───────────────────────────────────────────────────
const BASE_URL = __ENV.BASE_URL || 'http://localhost:4000';
const DURATION = __ENV.DURATION || '3m';
const RPS_TARGET = parseInt(__ENV.RPS_TARGET || '100');
const COLLECT_FULFILMENT = __ENV.FULFILMENT_METHOD || 'collection';

export const options = {
  scenarios: {
    menu_browse: {
      executor: 'ramping-vus',
      startVUs: 5,
      stages: [
        { duration: '30s', target: 10 },
        { duration: '1m', target: 20 },
        { duration: '30s', target: 5 },
      ],
    },
    order_placement: {
      executor: 'constant-arrival-rate',
      rate: Math.round(RPS_TARGET * 0.3),
      timeUnit: '1s',
      duration: DURATION,
      preAllocatedVUs: 50,
      maxVUs: Math.max(RPS_TARGET, 50),
    },
  },
  thresholds: {
    'http_req_duration{scenario:menu_browse}': ['p(95)<250'],
    'http_req_duration{scenario:order_placement}': ['p(95)<600'],
    'order_success_rate': ['rate>0.99'],
    'server_errors': ['count<10'],
  },
};

// ── Helpers ─────────────────────────────────────────────────────────
let productIdCache = null;

function getProductIds() {
  if (productIdCache) return productIdCache;
  const res = http.get(`${BASE_URL}/api/v1/products?per_page=10`);
  if (res.status !== 200) return [];
  try {
    const body = JSON.parse(res.body);
    // Orders take variant_id — flatten the embedded variants.
    // Wave E1: keep each dish's required modifier groups — a realistic
    // client satisfies required selections, so the bench does too.
    productIdCache = (body.data || []).flatMap(p => {
      const groups = (p.modifier_groups || [])
        .filter(g => g.required)
        .map(g => ({ group_id: g.id, option_ids: g.options.slice(0, Math.max(1, g.min_select || 1)).map(o => o.id) }));
      return (p.variants || []).map(v => ({ id: v.id, modifier_groups: groups }));
    });
  } catch { productIdCache = []; }
  return productIdCache;
}

function randomId() {
  return Math.random().toString(36).substring(2, 10);
}

// ── Workflows ───────────────────────────────────────────────────────
export function menuBrowse() {
  const res = http.get(`${BASE_URL}/api/v1/products?per_page=12&page=1`);
  browseLat.add(res.duration);
  check(res, {
    'browse 2xx': (r) => r.status === 200,
    'browse has products': (r) => {
      try { return JSON.parse(r.body).data?.length > 0; } catch { return false; }
    },
  });
}

export function orderPlacement() {
  const ids = getProductIds();
  if (ids.length === 0) {
    errorCount.add(1);
    return;
  }

  const variant = ids[Math.floor(Math.random() * ids.length)];
  const payload = JSON.stringify({
    email: `load-test-${randomId()}@test.local`,
    first_name: 'Load',
    last_name: 'Tester',
    items: [{ variant_id: variant.id, quantity: 1, modifier_groups: variant.modifier_groups }],
    consent_age: true,
    consent_research: true,
    consent_terms: true,
    fulfilment_method: COLLECT_FULFILMENT,
  });

  const res = http.post(`${BASE_URL}/api/v1/orders`, payload, {
    headers: {
      'Content-Type': 'application/json',
      'Idempotency-Key': `k6-${randomId()}-${Date.now()}`,
    },
  });

  orderLat.add(res.duration);
  const ok = res.status === 200;
  orderRate.add(ok);
  if (res.status >= 500) errorCount.add(1);

  check(res, {
    'order 200 or accepted': (r) => r.status === 200 || r.status === 429,
  });
}

export default function () {
  menuBrowse();
  sleep(1 + Math.random());
  orderPlacement();
  sleep(1 + Math.random());
}
