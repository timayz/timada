import { expect, test, type APIRequestContext, type Page } from "@playwright/test";

// Registering and signing in with an e-mail address. The codes are read back
// from the development mailbox of compose.yml (MailDev), whose REST API lists
// every message it received, all of a recipient's when asked. The mailbox is
// shared by every worker, so a spec reads only an address of its own.

export const MAILDEV = process.env.MAILDEV_URL ?? "http://localhost:1080";
export const PASSWORD = "correct horse battery";

export function uniqueEmail(prefix: string): string {
  return `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1_000_000)}@example.com`;
}

type MailDevMessage = {
  id: string;
  to: { address: string }[];
  from: { name: string; address: string }[];
  subject: string;
  text?: string;
  html?: string;
  // The mail's date, to the second.
  time: string;
};

async function messagesTo(request: APIRequestContext, email: string): Promise<MailDevMessage[]> {
  // MailDev picks the recipient's messages itself (an exact match: the suite's
  // addresses are lower case). The whole list is megabytes once the container
  // has been up for a few runs, every one of them parsed here at every poll.
  const response = await request.get(`${MAILDEV}/api/email`, { params: { "to.address": email } });
  expect(response.ok(), `the development mailbox at ${MAILDEV} must be up (make up)`).toBe(true);
  const mine = (await response.json()) as MailDevMessage[];
  return mine.sort((a, b) => new Date(a.time).getTime() - new Date(b.time).getTime());
}

/// How many messages `email` received so far; pass it to `latestCode` so a
/// code from an earlier step is never mistaken for the new one.
export async function mailCount(request: APIRequestContext, email: string): Promise<number> {
  return (await messagesTo(request, email)).length;
}

/// The 6-digit code in the newest message to `email` that carries one, once
/// more than `previous` messages have arrived (delivery is asynchronous, and
/// another mail, an order confirmation say, may land in between).
export async function latestCode(request: APIRequestContext, email: string, previous = 0): Promise<string> {
  let code = "";
  await expect(async () => {
    const messages = (await messagesTo(request, email)).slice(previous);
    const match = messages
      .map((m) => (m.text ?? m.html ?? "").match(/\b(\d{6})\b/))
      .filter((m) => m !== null)
      .at(-1);
    expect(match, `no code in ${messages.length} new message(s)`).toBeDefined();
    code = match![1];
  }).toPass({ timeout: 15_000 });
  return code;
}

/// The newest message to `email` whose subject starts with `subject`, once
/// more than `previous` such messages have arrived.
export async function mailTo(
  request: APIRequestContext,
  email: string,
  subject: string,
  previous = 0,
): Promise<MailDevMessage> {
  let found: MailDevMessage | undefined;
  await expect(async () => {
    const messages = (await messagesTo(request, email)).filter((m) => m.subject.startsWith(subject));
    expect(messages.length, `no "${subject}" mail to ${email} yet`).toBeGreaterThan(previous);
    found = messages[messages.length - 1];
  }).toPass({ timeout: 15_000 });
  return found!;
}

/// A shop mail's HTML escapes "/" in its links as "&#x2f;"; undo it so a
/// link can be matched as the shopper's mail client reads it.
export function unescapeSlashes(html: string | undefined): string {
  return (html ?? "").replaceAll("&#x2f;", "/");
}

/// How many messages to `email` whose subject starts with `subject` arrived.
export async function mailCountOf(request: APIRequestContext, email: string, subject: string): Promise<number> {
  return (await messagesTo(request, email)).filter((m) => m.subject.startsWith(subject)).length;
}

/// Submits `code` on the verification page.
export async function enterCode(page: Page, code: string) {
  await page.getByLabel("Code").fill(code);
  await page.locator("form", { has: page.getByLabel("Code") }).getByRole("button").click();
}

/// Creates an account from the sign-up page and confirms the address.
export async function registerWithEmail(page: Page, email: string, password = PASSWORD) {
  const before = await mailCount(page.request, email);
  await page.goto("/auth/register");
  await page.getByLabel("E-mail address").fill(email);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(page).toHaveURL(/\/auth\/email\/verify/);
  await enterCode(page, await latestCode(page.request, email, before));
  await expect(page).toHaveURL(/\/$/);
}

/// Signs in from the login page: password first, then the mailed code.
export async function signInWithEmail(page: Page, email: string, password = PASSWORD) {
  const before = await mailCount(page.request, email);
  await page.goto("/auth/login");
  await page.getByLabel("E-mail address").fill(email);
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page).toHaveURL(/\/auth\/email\/verify/);
  await enterCode(page, await latestCode(page.request, email, before));
  await expect(page).toHaveURL(/\/(\?.*)?$/);
}

export { test };
