import type { APIRequestContext } from "@playwright/test";
import crypto from "node:crypto";
import http from "node:http";
import { standInPort } from "./shard";
import { PNG } from "./storefront";

// A stand-in for AliExpress's open platform, for the browser suite: the
// account page says yes at once, the token calls hand out fixed tokens and
// `aliexpress.ds.product.get` answers with one product in two colours whose
// stock, cost and availability a spec changes. Orders placed with
// `aliexpress.ds.order.create` are kept, delivered by the services
// `aliexpress.ds.freight.query` offers, and read back with
// `aliexpress.trade.ds.order.get` once a spec ships them, or pushed to the
// dashboard's webhook as AliExpress would. `aliexpress.ds.text.search`
// answers with three items (`found`), one of them that product. Every call
// is checked against
// the platform app's secret the way AliExpress signs (HMAC-SHA256 over the
// path, then the sorted name+value pairs, upper-case hex). config/e2e.toml
// gives the dashboard the same key and secret and points it at the stand-in,
// and scripts/e2e.sh each next server 100 ports further on.

export const ALIEXPRESS_PORT = Number(process.env.E2E_ALIEXPRESS_PORT ?? standInPort(12114));
export const ALIEXPRESS_URL = `http://127.0.0.1:${ALIEXPRESS_PORT}`;

export const APP_KEY = "34567";
export const APP_SECRET = "ae-e2e-s3cret";
export const PRODUCT_ID = "1005006123456789";

type Sku = { id: string; colour: string; price: string; stock: number; shipsFrom?: string };
type Freight = { service_name: string; cents: number; tracking: boolean };
/// An item a search finds: `category` is AliExpress's own, `sku` the
/// combination its address names (none for an item that names none).
type FoundItem = { id: string; title: string; price: string; score: string; orders: string; category: string; sku?: string };
/// The number of the next order placed, whichever stand-in takes it:
/// AliExpress never gives one number twice, and the platform finds a push's
/// shop by it. Started from the clock, so a worker started again does not
/// hand out the numbers of the one before.
let nextOrder = 8_100_000_000_000_001 + (Date.now() % 100_000_000) * 10;

/// An order placed: what was asked for, and its parcel once shipped.
export type PlacedOrder = {
  id: string;
  address: Record<string, string>;
  items: { product_id: number; sku_attr: string; product_count: number; logistics_service_name: string }[];
  tryToPay: boolean;
  tracking?: string;
  /// Its parcel is at the door, since this time (milliseconds): a delivery
  /// heard of more than three days late is mailed to no one.
  delivered?: number;
  /// The courier came and could not hand its parcel over, at this time
  /// (milliseconds); forgotten once it is delivered.
  failedAt?: number;
  /// Closed by AliExpress without shipping.
  closed?: boolean;
};

export class FakeAliexpress {
  /// The calls made, by method or path, in order.
  readonly calls: string[] = [];
  /// Calls whose signature did not match.
  badSignatures = 0;
  /// The language each read of an order's parcels asked for, in order.
  readonly parcelLanguages: string[] = [];
  offline = false;
  /// How long the tokens handed out last, in seconds: a month by default.
  /// The dashboard renews a token a quarter of its life before it lapses, a
  /// day at most, so a month-long one is never renewed during a run, and a
  /// short one is renewed again and again, for every shop the suite
  /// connected, which keeps the store busy for the rest of the run.
  tokenLifetime = 30 * 86_400;
  /// How long the token a connection gets lasts, when it is not
  /// `tokenLifetime`: a renewal spec connects with a short one, renewed
  /// within seconds with a month-long one.
  connectionTokenLifetime: number | undefined = undefined;
  /// For how long, in seconds, the tokens a connection gets are renewed:
  /// two days when unset, as an app in test has it.
  connectionRefreshLifetime: number | undefined = undefined;
  /// The refresh tokens handed out, in order (each one unique, so a spec can
  /// tell its shop's renewal from another's).
  readonly refreshTokens: string[] = [];
  /// The refresh tokens connections got, in order.
  readonly connections: string[] = [];
  /// The refresh tokens renewals were asked with, in order.
  readonly renewedWith: string[] = [];
  /// The access token each refresh token was handed out with (each one
  /// unique, so a spec can end its shop's access and no other's).
  readonly accessOf = new Map<string, string>();
  /// The refresh token a renewal answered each refresh token with.
  readonly renewedTo = new Map<string, string>();
  /// The access tokens AliExpress takes no more: whatever is asked with one
  /// is answered `IllegalAccessToken`.
  readonly deadTokens = new Set<string>();
  /// The refresh tokens whose renewal is refused.
  readonly refusedRenewals = new Set<string>();
  readonly skus: Sku[] = [
    { id: "12000037001", colour: "Rose", price: "4.31", stock: 120 },
    { id: "12000037002", colour: "Blue", price: "5.50", stock: 0 },
  ];
  /// The ways AliExpress delivers, to anywhere.
  freight: Freight[] = [
    { service_name: "CAINIAO_PREMIUM", cents: 990, tracking: true },
    { service_name: "CAINIAO_STANDARD", cents: 0, tracking: true },
  ];
  /// What a search finds, whatever the keyword: the product a spec imports,
  /// one nobody rated yet whose address names no combination, and one of
  /// another of AliExpress's categories.
  readonly found: FoundItem[] = [
    { id: PRODUCT_ID, title: "Cat Tunnel Deluxe", price: "4.31", score: "4.8", orders: "1,000+", category: "200003696", sku: "12000037001" },
    { id: "1005009000000002", title: "Cat Tunnel Mini", price: "2.10", score: "", orders: "", category: "200003696" },
    { id: "1005009000000003", title: "Dog Tunnel", price: "19.90", score: "4.2", orders: "37", category: "200009999", sku: "12000039001" },
  ];
  /// What each search asked, in order.
  readonly searches: URLSearchParams[] = [];
  /// The orders placed, in order.
  readonly orders: PlacedOrder[] = [];
  /// How the next orders placed are answered, in turn: `lost` takes the
  /// order and answers with no number (AliExpress may have it), `refused`
  /// refuses it outright. Taken as usual once none is left.
  readonly placeAnswers: ("lost" | "refused")[] = [];
  private server?: http.Server;

  async start() {
    this.server = http.createServer((req, res) => {
      req.resume();
      req.on("end", () => this.handle(req, res));
    });
    await new Promise<void>((resolve) => this.server!.listen(ALIEXPRESS_PORT, "127.0.0.1", resolve));
  }

  async stop() {
    const closed = new Promise<void>((resolve) => this.server?.close(() => resolve()));
    // The sweeps of other specs' shops keep a pooled connection busy, and a
    // connection in use never counts as closed.
    this.server?.closeAllConnections();
    await closed;
  }

  sku(id: string): Sku {
    return this.skus.find((sku) => sku.id === id)!;
  }

  /// How an order names a combination.
  skuAttr(sku: Sku): string {
    const attr = `14:${this.skus.indexOf(sku) + 1}#${sku.colour}`;
    return sku.shipsFrom ? `${attr};200007763:${this.skus.indexOf(sku) + 1}#${sku.shipsFrom}` : attr;
  }

  /// The seller sends the parcel of an order.
  ship(orderId: string, tracking: string) {
    this.orders.find((order) => order.id === orderId)!.tracking = tracking;
  }

  /// The courier could not hand over the parcel of an order, just now.
  failDelivery(orderId: string) {
    this.orders.find((order) => order.id === orderId)!.failedAt = Date.now();
  }

  /// The parcel of an order reaches its shopper.
  deliver(orderId: string) {
    this.orders.find((order) => order.id === orderId)!.delivered = Date.now();
  }

  /// AliExpress closes an order without shipping it (the seller cancelled,
  /// or it was never paid).
  close(orderId: string) {
    this.orders.find((order) => order.id === orderId)!.closed = true;
  }

  /// AliExpress pushes an order's new status to the platform's webhook at
  /// `url` (its message push: the body signed with the app's key and
  /// secret in `Authorization`); the response.
  push(request: APIRequestContext, url: string, orderId: string, status: string, options: { signature?: string; body?: string } = {}) {
    const body =
      options.body ??
      JSON.stringify({
        data: { buyerId: 1861703697, orderId: Number(orderId), orderStatus: status },
        message_type: 53,
        seller_id: "1234",
        site: "ae_global",
        timestamp: Math.floor(Date.now() / 1000),
      });
    return request.post(url, {
      data: body,
      headers: { "content-type": "application/json", authorization: options.signature ?? pushSignature(body) },
    });
  }

  /// How many times an order was read (`aliexpress.trade.ds.order.get`).
  orderReads(): number {
    return this.calls.filter((call) => call === "aliexpress.trade.ds.order.get").length;
  }

  /// How many times an order's parcels were asked about (`aliexpress.ds.order.tracking.get`).
  parcelReads(): number {
    return this.calls.filter((call) => call === "aliexpress.ds.order.tracking.get").length;
  }

  private handle(req: http.IncomingMessage, res: http.ServerResponse) {
    const url = new URL(req.url ?? "/", ALIEXPRESS_URL);
    const json = (body: unknown) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    if (url.pathname === "/oauth/authorize") {
      this.calls.push("authorize");
      const back = new URL(url.searchParams.get("redirect_uri") ?? "");
      back.searchParams.set("code", "e2e-code");
      back.searchParams.set("state", url.searchParams.get("state") ?? "");
      res.writeHead(302, { location: back.toString() });
      res.end();
      return;
    }
    if (url.pathname.startsWith("/img/")) {
      res.writeHead(200, { "content-type": "image/png" });
      res.end(PNG);
      return;
    }
    const path = url.pathname.startsWith("/rest") ? url.pathname.slice("/rest".length) : undefined;
    const method = path ?? url.searchParams.get("method") ?? "";
    this.calls.push(method);
    if (!this.signed(url, path)) {
      this.badSignatures += 1;
      json({ error_response: { code: "IncompleteSignature", msg: "The request signature does not conform", request_id: "e2e" } });
      return;
    }
    if (method === "/auth/token/create" || method === "/auth/token/refresh") {
      const connecting = method === "/auth/token/create";
      const asked = url.searchParams.get("refresh_token") ?? "";
      if (!connecting) {
        this.renewedWith.push(asked);
        if (this.refusedRenewals.has(asked)) {
          json({ code: "IllegalRefreshToken", message: "The specified refresh token is invalid or expired", request_id: "e2e" });
          return;
        }
      }
      const refreshToken = `e2e-refresh-${crypto.randomUUID()}`;
      const accessToken = `e2e-access-${crypto.randomUUID()}`;
      this.refreshTokens.push(refreshToken);
      this.accessOf.set(refreshToken, accessToken);
      if (!connecting) {
        this.renewedTo.set(asked, refreshToken);
      }
      if (connecting) {
        this.connections.push(refreshToken);
      }
      json({
        code: "0",
        access_token: accessToken,
        refresh_token: refreshToken,
        expires_in: connecting ? (this.connectionTokenLifetime ?? this.tokenLifetime) : this.tokenLifetime,
        refresh_expires_in: connecting ? (this.connectionRefreshLifetime ?? 172_800) : 172_800,
        account: "shop@example.org",
        request_id: "e2e",
      });
      return;
    }
    if (this.deadTokens.has(url.searchParams.get("session") ?? "")) {
      json({
        error_response: {
          type: "ISV",
          code: "IllegalAccessToken",
          msg: "The specified access token is invalid or expired",
          request_id: "e2e",
        },
      });
      return;
    }
    if (method === "aliexpress.ds.product.get") {
      json(this.product());
      return;
    }
    if (method === "aliexpress.ds.text.search") {
      this.searches.push(url.searchParams);
      const category = url.searchParams.get("categoryId");
      const first = (url.searchParams.get("pageIndex") ?? "1") === "1";
      const found = first ? this.found.filter((item) => !category || item.category === category) : [];
      json({
        aliexpress_ds_text_search_response: {
          code: "00",
          data: {
            pageIndex: 1,
            pageSize: 20,
            totalCount: found.length,
            products: {
              selection_search_product: found.map((item) => ({
                itemId: item.id,
                title: item.title,
                // No picture: a page of the suite fetches nothing from outside.
                itemMainPic: "",
                itemUrl: `//www.aliexpress.com/item/${item.id}.html${item.sku ? `?skuId=${item.sku}` : ""}`,
                targetSalePrice: item.price,
                targetOriginalPriceCurrency: url.searchParams.get("currency"),
                salePrice: "33.00",
                salePriceCurrency: "CNY",
                orders: item.orders,
                score: item.score,
                evaluateRate: item.score ? "96.5" : "",
                cateId: `15,${item.category}`,
                type: "search",
              })),
            },
          },
        },
      });
      return;
    }
    if (method === "aliexpress.ds.freight.query") {
      const query = JSON.parse(url.searchParams.get("queryDeliveryReq") ?? "{}");
      if (!query.productId || !query.selectedSkuId || !query.shipToCountry || !query.quantity || !query.currency || !query.language || !query.locale) {
        json({ aliexpress_ds_freight_query_response: { result: { success: false, code: 500, msg: "missing parameters" } } });
        return;
      }
      json({
        aliexpress_ds_freight_query_response: {
          result: {
            success: true,
            code: 200,
            delivery_options: {
              delivery_option_d_t_o: this.freight.map((option) => ({
                code: option.service_name,
                free_shipping: option.cents === 0,
                shipping_fee_cent: String(option.cents),
                shipping_fee_currency: "EUR",
                tracking: option.tracking,
                ship_from_country: "CN",
                min_delivery_days: 7,
                max_delivery_days: 12,
              })),
            },
          },
        },
      });
      return;
    }
    if (method === "aliexpress.ds.order.create") {
      const request = JSON.parse(url.searchParams.get("param_place_order_request4_open_api_d_t_o") ?? "{}");
      const extend = JSON.parse(url.searchParams.get("ds_extend_request") ?? "{}");
      const items: PlacedOrder["items"] = request.product_items ?? [];
      const known = items.every(
        (item) =>
          String(item.product_id) === PRODUCT_ID &&
          this.skus.some((sku) => this.skuAttr(sku) === item.sku_attr) &&
          this.freight.some((option) => option.service_name === item.logistics_service_name),
      );
      const address = request.logistics_address ?? {};
      if (!known || items.length === 0) {
        json({ aliexpress_trade_buy_placeorder_response: { result: { is_success: false, error_code: "ERROR_WHEN_BUILD_FOR_PLACE_ORDER", error_msg: "unknown item" } } });
        return;
      }
      if (!address.address || !address.country || !address.full_name || !address.province || !address.mobile_no) {
        json({ aliexpress_trade_buy_placeorder_response: { result: { is_success: false, error_code: "B_DROPSHIPPER_DELIVERY_ADDRESS_VALIDATE_FAIL", error_msg: "address" } } });
        return;
      }
      const answer = this.placeAnswers.shift();
      if (answer === "refused") {
        json({ aliexpress_trade_buy_placeorder_response: { result: { is_success: false, error_code: "B_DROPSHIPPER_DELIVERY_ADDRESS_VALIDATE_FAIL", error_msg: "address" } } });
        return;
      }
      const id = String(nextOrder++);
      this.orders.push({ id, address, items, tryToPay: extend.payment?.try_to_pay === "true" });
      if (answer === "lost") {
        json({ aliexpress_trade_buy_placeorder_response: { result: { is_success: true, order_list: [] } } });
        return;
      }
      json({ aliexpress_trade_buy_placeorder_response: { result: { is_success: true, order_list: { number: [Number(id)] } } } });
      return;
    }
    if (method === "aliexpress.trade.ds.order.get") {
      const id = url.searchParams.get("order_id") ?? "";
      const order = this.orders.find((placed) => placed.id === id);
      if (!order) {
        json({ aliexpress_trade_ds_order_get_response: { rsp_code: "404", rsp_msg: "order not found" } });
        return;
      }
      json({
        aliexpress_trade_ds_order_get_response: {
          rsp_code: "200",
          rsp_msg: "Call succeeds",
          result: {
            order_status: order.tracking
              ? "WAIT_BUYER_ACCEPT_GOODS"
              : order.closed
                ? "FINISH"
                : order.tryToPay
                  ? "WAIT_SELLER_SEND_GOODS"
                  : "PLACE_ORDER_SUCCESS",
            logistics_status: order.tracking ? "SELLER_SEND_GOODS" : order.closed ? "NO_LOGISTICS" : "WAIT_SELLER_SEND_GOODS",
            logistics_info_list: order.tracking
              ? { ae_order_logistics_info: [{ logistics_no: order.tracking, logistics_service: "CAINIAO_STANDARD" }] }
              : {},
          },
        },
      });
      return;
    }
    if (method === "aliexpress.ds.order.tracking.get") {
      // Every parcel shipped has left China, and is at the door once
      // delivered; the steps are the same for all, the latest first, worded
      // in the language asked for when it is French.
      const id = url.searchParams.get("ae_order_id") ?? "";
      const language = url.searchParams.get("language") ?? "";
      this.parcelLanguages.push(language);
      const order = this.orders.find((placed) => placed.id === id);
      const french = language === "fr_FR";
      json({
        aliexpress_ds_order_tracking_get_response: {
          result: order?.tracking
            ? {
                ret: "true",
                data: {
                  tracking_detail_line_list: [
                    {
                      mail_no: order.tracking,
                      carrier_name: "AliExpress Selection Standard",
                      cp_name: "YunExpress",
                      cp_website_url: "https://www.yunexpress.com/",
                      eta_time_stamps: "1795219200000",
                      detail_node_list: [
                        ...(order.delivered
                          ? [
                              {
                                time_stamp: String(order.delivered),
                                tracking_name: "Delivered",
                                tracking_detail_desc: french ? "Colis livré" : "Package delivered",
                              },
                            ]
                          : order.failedAt
                            ? [
                                {
                                  time_stamp: String(order.failedAt),
                                  tracking_name: "Delivery attempt",
                                  tracking_detail_desc: french ? "Tentative de livraison échouée" : "Delivery attempt failed",
                                },
                              ]
                            : []),
                        {
                          time_stamp: "1794211200000",
                          tracking_name: "In transit",
                          tracking_detail_desc: french ? "Départ du pays d'origine" : "Departed from origin country",
                        },
                        {
                          time_stamp: "1794132720000",
                          tracking_name: "Accepted",
                          tracking_detail_desc: french ? "Colis pris en charge par le transporteur" : "Shipment accepted by carrier",
                        },
                      ],
                    },
                  ],
                },
              }
            : { ret: "false", code: "TRACKING DATA NOT FOUND", msg: "TRACKING DATA NOT FOUND" },
        },
      });
      return;
    }
    json({ error_response: { code: "InvalidApiPath", msg: `unknown call ${method}`, request_id: "e2e" } });
  }

  private signed(url: URL, path: string | undefined): boolean {
    const params = [...url.searchParams.entries()].filter(([name]) => name !== "sign");
    params.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
    const base = (path ?? "") + params.map(([name, value]) => name + value).join("");
    const expected = crypto.createHmac("sha256", APP_SECRET).update(base).digest("hex").toUpperCase();
    return url.searchParams.get("sign") === expected;
  }

  private product() {
    return {
      aliexpress_ds_product_get_response: {
        rsp_code: "200",
        rsp_msg: "Call succeeds",
        result: {
          ae_item_base_info_dto: {
            product_id: Number(PRODUCT_ID),
            subject: "Cat Tunnel Deluxe",
            detail: "<p>A <b>crinkly</b> tunnel cats hide in.</p>",
            // The seller's listing currency; the combinations are quoted
            // in the market's.
            currency_code: "CNY",
            product_status_type: this.offline ? "offline" : "onSelling",
          },
          ae_multimedia_info_dto: { image_urls: `${ALIEXPRESS_URL}/img/main1.png;${ALIEXPRESS_URL}/img/main2.png` },
          ae_item_sku_info_dtos: {
            ae_item_sku_info_d_t_o: this.skus.map((sku) => ({
              sku_id: sku.id,
              sku_attr: this.skuAttr(sku),
              offer_sale_price: sku.price,
              currency_code: "EUR",
              sku_available_stock: sku.stock,
              sku_stock: sku.stock > 0,
              ae_sku_property_dtos: {
                ae_sku_property_d_t_o: [
                  {
                    sku_property_name: "Colour",
                    sku_property_value: sku.colour,
                    sku_image: `${ALIEXPRESS_URL}/img/${sku.colour.toLowerCase()}.png`,
                  },
                  ...(sku.shipsFrom ? [{ sku_property_name: "Ships From", sku_property_value: sku.shipsFrom }] : []),
                ],
              },
            })),
          },
          ae_item_properties: { ae_item_property: [{ attr_name: "Material", attr_value: "Polyester" }] },
        },
      },
    };
  }
}

/// What AliExpress puts in `Authorization` for a pushed `body`: HMAC-SHA256
/// of the app key followed by the body, keyed by the secret, in lower hex.
export function pushSignature(body: string, appKey = APP_KEY, appSecret = APP_SECRET): string {
  return crypto.createHmac("sha256", appSecret).update(appKey + body).digest("hex");
}
