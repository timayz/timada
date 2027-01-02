import crypto from "node:crypto";
import http from "node:http";
import type { Page } from "@playwright/test";
import { standInPort } from "./shard";

// A stand-in for Stripe's API for the browser suite: every call goes on to
// stripe-mock (compose.yml), so the dashboard reads answers shaped exactly as
// Stripe's, and what stripe-mock forgets is kept here: the metadata and
// amount a payment was opened with, the idempotency key that opened it,
// whether the shopper confirmed it (its money held), and whether the money
// was then taken or the hold given back. config/e2e.toml points the dashboard
// at it, and scripts/e2e.sh each next server 100 ports further on.

export const STRIPE_PORT = Number(process.env.E2E_STRIPE_PORT ?? standInPort(12112));
const STRIPE_MOCK = process.env.E2E_STRIPE_MOCK_URL ?? "http://localhost:12111";

type Intent = {
  id: string;
  amount: number;
  currency: string;
  metadata: Record<string, string>;
  /// The shopper confirmed it: the money is held on their card.
  authorized: boolean;
  /// The money was taken.
  captured: boolean;
  /// What was taken of it: less than `amount` when the shop asked for less
  /// (`amount_to_capture`), the rest of the hold going back.
  taken?: number;
  /// The hold was given back, or the form closed.
  cancelled: boolean;
  /// The payment's own capture method: none, as it is not held as a whole.
  captureMethod: string | null;
  /// The methods asked to hold the money when the shopper pays (`manual`),
  /// to be taken by the shop; any other takes it at once.
  held: string[];
  /// The methods left out of the payment.
  leftOut: string[];
};

export class FakeStripe {
  readonly intents = new Map<string, Intent>();
  private readonly byKey = new Map<string, string>();
  readonly refunds: { payment_intent: string; amount: number }[] = [];
  /// The answer to each refund asked under a key, kept from the moment it
  /// is asked: every node of a work group asks under the order's key.
  private readonly refundByKey = new Map<string, ReturnType<FakeStripe["forward"]>>();
  /// Each refund made, as Stripe answered it, and how it stands since.
  private readonly kept: Record<string, unknown>[] = [];
  /// How many refunds were made in Stripe's own dashboard.
  private byHand = 0;
  /// The endpoints the merchant added in Stripe's dashboard: where its
  /// webhooks go, and the events each is sent.
  endpoints: { url: string; enabled_events: string[]; status?: string }[] = [];
  /// The payment methods the merchant turned on in Stripe's dashboard, as
  /// Stripe names them: what the account's default configuration offers.
  methods: string[] = ["card"];
  /// Whether the key may not read them, as a restricted key without the
  /// permission: Stripe then refuses the list.
  methodsRefused = false;
  private server?: http.Server;

  async start() {
    this.server = http.createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => (body += chunk));
      req.on("end", () => {
        this.handle(req, body)
          .then(({ status, json }) => {
            res.writeHead(status, { "content-type": "application/json" });
            res.end(JSON.stringify(json));
          })
          .catch((err) => {
            res.writeHead(500, { "content-type": "application/json" });
            res.end(JSON.stringify({ error: { message: String(err) } }));
          });
      });
    });
    await new Promise<void>((resolve) => this.server!.listen(STRIPE_PORT, "127.0.0.1", resolve));
  }

  async stop() {
    await new Promise<void>((resolve) => this.server?.close(() => resolve()));
  }

  /// The payment opened for a cart.
  intentOfCart(cartId: string): Intent | undefined {
    return [...this.intents.values()].find((intent) => intent.metadata.cart_id === cartId);
  }

  /// The last payment opened.
  lastIntent(): Intent | undefined {
    return [...this.intents.values()].at(-1);
  }

  /// The merchant refunds the payment, or some of it, in Stripe's own
  /// dashboard: the shop is told by `charge.refunded`. The refund's id.
  async refundByHand(paymentIntent: string, amount: number): Promise<string> {
    const shape = await fetch(`${STRIPE_MOCK}/v1/refunds/re_1`, {
      headers: { authorization: "Bearer sk_test_123" },
    });
    const id = `re_hand_${++this.byHand}`;
    const refund = (await shape.json()) as Record<string, unknown>;
    this.kept.push({ ...refund, id, amount, payment_intent: paymentIntent, status: "succeeded" });
    return id;
  }

  /// The bank sends back the money of the payment's refunds: each failed,
  /// for `reason`. Their ids, to tell the shop of (`refund.failed`).
  failRefunds(paymentIntent: string, reason: string): string[] {
    const failed = this.kept.filter((refund) => refund.payment_intent === paymentIntent);
    for (const refund of failed) {
      refund.status = "failed";
      refund.failure_reason = reason;
    }
    return failed.map((refund) => String(refund.id));
  }

  /// The shopper confirms the payment: its money is held, to be taken.
  pay(id: string) {
    this.intents.get(id)!.authorized = true;
  }

  private async forward(req: http.IncomingMessage, body: string) {
    const response = await fetch(`${STRIPE_MOCK}${req.url}`, {
      method: req.method,
      headers: {
        authorization: req.headers.authorization ?? "Bearer sk_test_123",
        "content-type": "application/x-www-form-urlencoded",
      },
      body: req.method === "GET" ? undefined : body,
    });
    return { status: response.status, json: (await response.json()) as Record<string, unknown> };
  }

  private async handle(req: http.IncomingMessage, body: string) {
    const path = (req.url ?? "").split("?")[0];
    // stripe-mock lists an endpoint of its own making: the list is kept here.
    if (req.method === "GET" && path === "/v1/webhook_endpoints") {
      const data = this.endpoints.map((endpoint, index) => ({
        id: `we_${index}`,
        object: "webhook_endpoint",
        status: "enabled",
        ...endpoint,
      }));
      return { status: 200, json: { object: "list", url: path, has_more: false, data } };
    }
    // stripe-mock answers one configuration of its own making: the methods
    // turned on are kept here. One turned off is listed too, as at Stripe.
    if (req.method === "GET" && path === "/v1/payment_method_configurations") {
      if (this.methodsRefused) {
        const message = "The provided key does not have the required permissions for this endpoint.";
        return { status: 403, json: { error: { type: "invalid_request_error", message } } };
      }
      const on = { available: true, display_preference: { overridable: null, preference: "on", value: "on" } };
      const off = { available: false, display_preference: { overridable: null, preference: "off", value: "off" } };
      const data = [
        {
          id: "pmc_e2e",
          object: "payment_method_configuration",
          active: true,
          application: null,
          is_default: true,
          livemode: false,
          name: "Default",
          parent: null,
          ...Object.fromEntries(["card", "ideal", "bancontact", "klarna", "paypal"].map((method) => [method, off])),
          ...Object.fromEntries(this.methods.map((method) => [method, on])),
        },
      ];
      return { status: 200, json: { object: "list", url: path, has_more: false, data } };
    }
    // A refund asked again under a key already seen is the same refund, as
    // at Stripe: it has the first answer, and counts once.
    if (req.method === "POST" && path === "/v1/refunds") {
      const key = String(req.headers["idempotency-key"] ?? "");
      const asked = key ? this.refundByKey.get(key) : undefined;
      if (asked) return asked;
      const form = new URLSearchParams(body);
      const paymentIntent = String(form.get("payment_intent"));
      const amount = Number(form.get("amount"));
      this.refunds.push({ payment_intent: paymentIntent, amount });
      const made = this.forward(req, body).then((answer) => {
        // The mark timada asks with comes back on every read of it.
        const metadata = Object.fromEntries(
          [...form].flatMap(([name, value]) => {
            const match = /^metadata\[(.+)\]$/.exec(name);
            return match ? [[match[1], value]] : [];
          }),
        );
        this.kept.push({ ...answer.json, amount, metadata, payment_intent: paymentIntent });
        return answer;
      });
      if (key) {
        this.refundByKey.set(key, made);
        // No answer at all is no refund: the key is free to be asked again.
        made.catch(() => this.refundByKey.delete(key));
      }
      return made;
    }
    // The refunds of a payment one of whose refunds the test said failed,
    // or made by hand: stripe-mock knows none of that, the list is kept
    // here, and answered with the most recent first, as Stripe does.
    if (req.method === "GET" && path === "/v1/refunds") {
      const query = new URL(req.url ?? "", "http://stripe").searchParams;
      const data = this.kept.filter((refund) => refund.payment_intent === query.get("payment_intent"));
      if (data.some((refund) => refund.status === "failed" || String(refund.id).startsWith("re_hand_"))) {
        return { status: 200, json: { object: "list", url: path, has_more: false, data: data.reverse() } };
      }
    }
    const answer = await this.forward(req, body);
    if (req.method === "POST" && path === "/v1/payment_intents") {
      const form = new URLSearchParams(body);
      const key = String(req.headers["idempotency-key"] ?? "");
      const known = key ? this.byKey.get(key) : undefined;
      if (!known) {
        const metadata: Record<string, string> = {};
        const held: string[] = [];
        const leftOut: string[] = [];
        for (const [name, value] of form) {
          const match = /^metadata\[(.+)\]$/.exec(name);
          if (match) metadata[match[1]] = value;
          const method = /^payment_method_options\[(.+)\]\[capture_method\]$/.exec(name);
          if (method && value === "manual") held.push(method[1]);
          if (/^excluded_payment_method_types\[\d+\]$/.test(name)) leftOut.push(value);
        }
        const id = String(answer.json.id);
        this.intents.set(id, {
          id,
          amount: Number(form.get("amount")),
          currency: String(form.get("currency")),
          metadata,
          authorized: false,
          captured: false,
          cancelled: false,
          captureMethod: form.get("capture_method"),
          held,
          leftOut,
        });
        if (key) this.byKey.set(key, id);
      }
      return { status: 200, json: this.patch(answer.json, known ?? String(answer.json.id)) };
    }
    const intent = /^\/v1\/payment_intents\/([^/]+)$/.exec(path);
    if (req.method === "GET" && intent) {
      return { status: 200, json: this.patch(answer.json, intent[1]) };
    }
    // Taking the held money, or giving the hold back: stripe-mock answers
    // any payment as it pleases, the state is kept here.
    const action = /^\/v1\/payment_intents\/([^/]+)\/(capture|cancel)$/.exec(path);
    const acted = action ? this.intents.get(action[1]) : undefined;
    if (req.method === "POST" && action && acted) {
      if (action[2] === "capture") {
        if (!acted.authorized || acted.cancelled) {
          return {
            status: 400,
            json: { error: { type: "invalid_request_error", message: "This PaymentIntent could not be captured." } },
          };
        }
        acted.captured = true;
        const asked = Number(new URLSearchParams(body).get("amount_to_capture"));
        acted.taken = asked > 0 ? Math.min(asked, acted.amount) : acted.amount;
      } else if (acted.captured) {
        return {
          status: 400,
          json: { error: { type: "invalid_request_error", message: "This PaymentIntent was captured." } },
        };
      } else {
        acted.cancelled = true;
      }
      return { status: 200, json: this.patch(answer.json, acted.id) };
    }
    return answer;
  }

  private patch(json: Record<string, unknown>, id: string) {
    const intent = this.intents.get(id);
    if (!intent) return json;
    return {
      ...json,
      id,
      client_secret: `${id}_secret_e2e`,
      amount: intent.amount,
      amount_capturable: intent.authorized && !intent.captured && !intent.cancelled ? intent.amount : 0,
      amount_received: intent.captured ? (intent.taken ?? intent.amount) : 0,
      currency: intent.currency,
      metadata: intent.metadata,
      capture_method: "automatic_async",
      // stripe-mock's charge says nothing true about this payment.
      latest_charge: null,
      cancellation_reason: intent.cancelled ? "requested_by_customer" : null,
      status: intent.captured
        ? "succeeded"
        : intent.cancelled
          ? "canceled"
          : intent.authorized
            ? "requires_capture"
            : "requires_payment_method",
    };
  }
}

/// The `Stripe-Signature` header Stripe would send with `body`.
export function stripeSignature(body: string, secret: string): string {
  const t = Math.floor(Date.now() / 1000);
  const v1 = crypto.createHmac("sha256", secret).update(`${t}.${body}`).digest("hex");
  return `t=${t},v1=${v1}`;
}

/// Stripe.js as the checkout page loads it, faked: the elements mount
/// nothing (and offer no wallet), and confirming a payment goes straight to
/// the return page as Stripe does once the shopper confirmed it, with the
/// payment's client secret in the address. What the page created the elements with is
/// kept on `window.__stripe`, the billing details it confirmed with in
/// `sessionStorage.confirmed`.
const STRIPE_JS = `
window.Stripe = (key) => {
  // The handlers an element was given, by "type:event", for a test to call.
  window.__stripe = { key, on: {} };
  return {
    elements(options) {
      window.__stripe.elements = options;
      return {
        create(type, options) {
          window.__stripe[type] = options ?? {};
          return {
            mount(target) { window.__stripe.mounted = [...(window.__stripe.mounted ?? []), target]; },
            on(event, handler) { window.__stripe.on[type + ":" + event] = handler; },
          };
        },
        update(options) { Object.assign(window.__stripe.elements, options); },
        submit: async () => ({}),
      };
    },
    async confirmPayment({ clientSecret, confirmParams }) {
      sessionStorage.setItem("confirmed", JSON.stringify(confirmParams.payment_method_data ?? null));
      const url = new URL(confirmParams.return_url);
      url.searchParams.set("payment_intent_client_secret", clientSecret);
      url.searchParams.set("redirect_status", "succeeded");
      location.assign(url.href);
      return new Promise(() => {});
    },
  };
};
`;

export async function fakeStripeJs(page: Page) {
  await page.route(/^https:\/\/js\.stripe\.com\/v3/, (route) =>
    route.fulfill({ contentType: "text/javascript", body: STRIPE_JS }),
  );
}
