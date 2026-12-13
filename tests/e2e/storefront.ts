import { expect, type APIRequestContext, type Page } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { STORE_API_PORT } from "./shard";

// Shared between the specs of the storefront: a merchant mints an API key and
// publishes products in the dashboard, then the storefront binary (a separate
// process built on timada-storefront) is booted with the key and followed
// until it has synced the catalog.

/// The store API address the storefront connects to: this worker's server's.
export const STORE_ADDR = process.env.E2E_STORE_ADDR ?? `127.0.0.1:${STORE_API_PORT}`;

/// A 1x1 PNG, as the bytes a browser posts when a file is chosen.
export const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);

/// What `mintKey` reads back: the token and the addresses the storefront needs.
export type StoreKey = { token: string; mediaUrl: string; apiUrl?: string };

/// Mints a key on the tenant's page and reads it, with the address the
/// tenant's pictures are served from and the dashboard's own. `sell` adds
/// store:checkout to the default read scope.
export async function mintKey(
  page: Page,
  slug: string,
  sell = false,
): Promise<{ token: string; mediaUrl: string; apiUrl: string }> {
  await page.goto(`/t/${slug}/api-keys`);
  await page.getByLabel("Label").fill("Example storefront");
  if (sell) {
    await page.getByRole("checkbox", { name: "store:checkout" }).first().check();
  }
  await page.getByRole("button", { name: "Create key" }).click();
  const token = (await page.locator("[data-api-key-token]").textContent())?.trim() ?? "";
  expect(token).toMatch(/^tk_/);
  const mediaUrl = (await page.locator("[data-media-url]").textContent())?.trim() ?? "";
  expect(mediaUrl).toContain("/media/");
  const apiUrl = (await page.locator("[data-api-url]").textContent())?.trim() ?? "";
  expect(apiUrl).toMatch(/^https?:\/\//);
  return { token, mediaUrl, apiUrl };
}

/// Creates a product and returns its page's address.
async function createProduct(page: Page, slug: string, name: string) {
  await page.goto(`/t/${slug}/products`);
  await page.getByLabel("Name").fill(name);
  await page.getByRole("button", { name: "Create product" }).click();
  await expect(page.getByRole("status")).toContainText("Product created.");
  return page.url().split("?")[0];
}

/// Files the product at `url` under the category whose menu text contains
/// `category`, once the category list shows it.
export async function fileUnder(page: Page, url: string, category: string) {
  await page.goto(`${url}?tab=categories`);
  await expect(page.getByLabel("Category")).toContainText(category, { timeout: 15_000 });
  const select = page.getByLabel("Category");
  const value = await select.locator("option", { hasText: category }).first().getAttribute("value");
  await select.selectOption(value ?? "");
  await page.getByRole("button", { name: "Add to category" }).click();
  await expect(page.getByRole("status")).toContainText("Added to the category.");
}

async function publish(page: Page) {
  await page.getByRole("button", { name: "Publish" }).click();
  await expect(page.locator("[data-product-status]")).toHaveAttribute("data-product-status", "published");
}

/// Creates a published product priced at `amount`, filed under the category
/// whose menu text contains `category` when one is given.
export async function publishProduct(page: Page, slug: string, name: string, amount: string, category?: string) {
  const url = await createProduct(page, slug, name);
  await page.getByLabel("Price").fill(amount);
  await page.getByRole("button", { name: "Set price" }).click();
  if (category) await fileUnder(page, url, category);
  await publish(page);
  return url;
}

/// Creates a published product that varies by one `option`, one variant per
/// `[value, price]` given, filed under `category` when one is given. It has
/// no price of its own: the listing shows the range.
export async function publishVariedProduct(
  page: Page,
  slug: string,
  name: string,
  option: string,
  variants: [string, string][],
  category?: string,
) {
  const url = await createProduct(page, slug, name);
  await page.goto(`${url}?tab=variants`);
  await page.getByLabel("Add an option").fill(option);
  await page.getByLabel("Values, one a line").fill(variants.map(([value]) => value).join("\n"));
  await page.getByRole("button", { name: "Add option" }).click();
  await expect(page.getByRole("status")).toContainText("Option added.");
  for (const [value, amount] of variants) {
    await page.goto(`${url}?tab=variants`);
    await page.getByLabel(option, { exact: true }).selectOption(value);
    await page.getByLabel("Variant price").fill(amount);
    await page.getByRole("button", { name: "Add variant" }).click();
    await expect(page.getByRole("status")).toContainText("Variant added.");
  }
  if (category) await fileUnder(page, url, category);
  await page.goto(url);
  await publish(page);
  return url;
}

/// The storefront binary from `target/debug`, run as a child process on
/// `port` with a throwaway database. One instance per spec; `stop` it after
/// each test.
export class StorefrontApp {
  /// Where it serves, for the browser and the API client.
  readonly url: string;
  private child: ChildProcess | undefined;
  private dir: string | undefined;

  constructor(readonly port: number) {
    this.url = `http://127.0.0.1:${port}`;
  }

  /// Boots it with `token` and waits for it to have synced at
  /// least `products` products.
  /// `env` adds settings to its environment (`PUBLIC_URL`).
  async start(
    request: APIRequestContext,
    key: StoreKey,
    products: number,
    env: Record<string, string> = {},
  ): Promise<void> {
    this.launch(key, STORE_ADDR, env);
    await expect(async () => {
      const response = await request.get(`${this.url}/store/status`);
      expect(response.ok()).toBe(true);
      const status = (await response.json()) as { connected: boolean; products: number };
      expect(status.connected).toBe(true);
      expect(status.products).toBeGreaterThanOrEqual(products);
    }).toPass({ timeout: 30_000 });
  }

  /// Boots it against a store API nothing answers at (`storeAddr`), and
  /// waits for it to serve all the same: the status says it is not
  /// connected, and the pages serve the (empty) local copy.
  async startAway(request: APIRequestContext, key: StoreKey, storeAddr: string): Promise<void> {
    this.launch(key, storeAddr);
    await expect(async () => {
      const response = await request.get(`${this.url}/store/status`);
      expect(response.status()).toBe(503);
      const status = (await response.json()) as { connected: boolean };
      expect(status.connected).toBe(false);
    }).toPass({ timeout: 30_000 });
  }

  private launch(
    { token, mediaUrl, apiUrl }: StoreKey,
    storeAddr: string,
    env: Record<string, string> = {},
  ): void {
    this.dir = fs.mkdtempSync(path.join(os.tmpdir(), "timada-storefront-"));
    this.child = spawn(path.resolve("target/debug/storefront"), [], {
      env: {
        ...process.env,
        STORE_ADDR: storeAddr,
        STORE_TOKEN: token,
        STORE_MEDIA_URL: mediaUrl,
        ...(apiUrl ? { STORE_API_URL: apiUrl } : {}),
        STORE_DB: path.join(this.dir, "storefront.db"),
        HOST: "127.0.0.1",
        PORT: String(this.port),
        ...env,
      },
      stdio: "inherit",
    });
  }

  /// Tells the process to stop as a host does (SIGTERM) and answers with its
  /// exit code once it has gone: `null` if the signal killed it outright.
  async terminate(): Promise<number | null> {
    const child = this.child!;
    const exited = new Promise<number | null>((resolve) =>
      child.once("exit", (code) => resolve(code)),
    );
    child.kill("SIGTERM");
    const code = await exited;
    this.child = undefined;
    return code;
  }

  /// Kills the process and removes its database; a no-op when not started.
  stop(): void {
    this.child?.kill();
    this.child = undefined;
    if (this.dir) {
      fs.rmSync(this.dir, { recursive: true, force: true });
      this.dir = undefined;
    }
  }
}
