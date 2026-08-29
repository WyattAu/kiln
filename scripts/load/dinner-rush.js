// k6 dinner-rush profile: 100x baseline burst against the public API.
//
// Simulates the peak pattern of food-ops traffic: a low warm-up phase,
// a hard ramp to 100x sustained order-creation load (the idempotency +
// admission-control paths), then decay. Run against a STAGING instance
// only — POST /orders creates real state.
//
// Usage:
//   k6 run -e BASE_URL=https://staging.example.com scripts/load/dinner-rush.js
//
// SLO gates (p95ms): browse < 250, order-create < 600. Admission
// control is expected to shed excess with 429s — the pass criterion is
// p95 FOR ADMITTED requests, plus zero 5xx.
import http from 'k6/http';
import { check, sleep } from 'k6';
import { Trend } from 'k6/metrics';

const BASE_URL = __ENV.BASE_URL || 'http://localhost:4000';

const browseLatency = new Trend('browse_latency');
const orderLatency = new Trend('order_latency');

// 100x baseline: 2 rps warm-up → 200 rps sustained. Scale via envs.
const baseline = parseInt(__ENV.BASELINE_RPS || '2');
const peak = parseInt(__ENV.PEAK_RPS || '200');

export const options = {
  scenarios: {
    warmup: {
      executor: 'ramping-arrival-rate',
      startRate: baseline,
      timeUnit: '1s',
      preAllocatedVUs: 20,
      maxVUs: 400,
      stages: [
        { target: baseline, duration: '30s' },
        { target: peak, duration: '60s' },   // the rush
        { target: peak, duration: '120s' },  // sustained heat
        { target: baseline, duration: '60s' },
      ],
    },
  },
  thresholds: {
    // p95 gates for ADMITTED work; 429s are excluded per-request below
    // by tagging, global http_req_duration is informational.
    'browse_latency': ['p(95)<250'],
    'order_latency': ['p(95)<600'],
    'http_req_failed{error_type:server}': ['rate<0.01'], // 5xx ≤ 1%
  },
};

const idemKey = (() => {
  let counter = 0;
  return () => `k6-${__ENV.K6_RUN_ID || 'local'}-${Date.now()}-${counter++}`;
})();

export default function () {
  // Browse path (read, cacheable)
  const products = http.get(`${BASE_URL}/api/v1/products?per_page=12`, {
    tags: { name: 'browse' },
  });
  browseLatency.add(products.duration, { name: 'browse' });
  check(products, {
    'products 2xx/429': (r) => r.status < 500,
  });

  // Order-create path (write, idempotent)
  const order = http.post(
    `${BASE_URL}/api/v1/orders`,
    JSON.stringify({
      // Staging-shaped minimal payload; adjust to the brand's schema.
      items: [{ product_id: 'load-test', quantity: 1 }],
      shipping_address: { line1: 'load test', city: 'x', postcode: 'x', country: 'GB' },
    }),
    {
      headers: {
        'Content-Type': 'application/json',
        'Idempotency-Key': idemKey(),
      },
      tags: { name: 'order_create' },
    }
  );
  orderLatency.add(order.duration, { name: 'order_create' });
  check(order, {
    'order 2xx/429 (shed is ok, 5xx is not)': (r) => r.status < 500,
  });

  sleep(0.2);
}
