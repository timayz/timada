//! `/checkout`: one page from the cart to the payment. The shopper's
//! details, the address and Stripe's Payment Element sit side by side with
//! the cart, which can still be changed there. Stripe's form shows before
//! any payment is open (its "deferred" mode): the button asks to pay
//! (`/checkout/start`), which opens the payment for the cart as it stands, then
//! confirms it in the browser, which comes back to `/checkout/complete`. The
//! total the page showed travels with the request, so a price the shopper
//! did not see is never charged. The merchant's checkout offers show as
//! cards above the payment, each with an Add button that puts its item in
//! the cart and comes back here.
//!
//! In a shop that prices countries apart, the form names every country the
//! goods can go to. Picking one that pays other prices than the page shows
//! prices the page for it, in place: the script asks for this page again
//! with the country in its address (`?country=DE`, which the browser keeps
//! as the country chooser's would), and puts what the answer prices where
//! the old stood. What the shopper typed stays, and a notice says the prices
//! changed. A cart holding something not sold there stays as it was, on the
//! country it was priced for.

pub mod complete;
pub mod countries;
pub mod places;
pub mod start;

use std::borrow::Cow;

use timada_storefront::{
    Asked, CheckoutForm, CheckoutOpening, OfferView, VatEstimate, accepts_business_buyers,
    ask_to_pay, countries_for, express_rates, menu, payment_setup, recent_reviews,
};
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{RouterErrorExt, SeeOther, see_other},
        href, page, query_params, route,
    },
    view::{Unescaped, View, view},
};

use crate::app::account::sign_in::sign_in_url;
use crate::app::cart::{cart_url, discount, summary_line};
use crate::app::words::t;
use crate::app::{document, say};
use countries::{DEFAULT_COUNTRY, country_name};
use timada_storefront::browser::{accounts_enabled, checkout_draft, signed_in};
use timada_storefront::current_cart;

/// How many reviews the page shows beside the cart.
const REVIEWS_SHOWN: u32 = 3;

/// Mounts Stripe's Payment and Express Checkout elements before any payment
/// is open, keeps the VAT line in step with the country, and pays on submit:
/// ask the store to open the payment, then confirm it with Stripe. Static and
/// trusted: everything it needs comes from the form's `data-` attributes.
const CHECKOUT_SCRIPT: &str = r##"
const form = document.querySelector("[data-checkout-form]");
const button = form.querySelector("button.place");
const error = document.querySelector("[data-payment-error]");
let vat = document.querySelector("[data-checkout-vat]");
// The word on taxes asked for at delivery, for the countries and the
// shipping methods the total holds none of them for.
let atDelivery = document.querySelector("[data-checkout-at-delivery]");
const country = form.elements.country;
// Absent when the shop does not sell to businesses.
const vatNumber = form.elements.vat_number;
// The script's own sentences, in the page's language.
const words = form.dataset;
const language = document.documentElement.lang || "fr";

// The shipping method picked, among those that ship to the country.
let methods = [...form.querySelectorAll("input[name=shipping_method]")];
let noShipping = form.querySelector("[data-no-shipping]");
let shippingLine = document.querySelector("[data-checkout-shipping]");
let totalLine = document.querySelector("[data-checkout-total]");
const placeTotal = form.querySelector("[data-place-total]");
let goods = Number(form.dataset.goods);
const picked = () => methods.find((method) => method.checked && !method.disabled);

function showVat() {
  if (atDelivery) {
    const asked = JSON.parse(country.selectedOptions[0]?.dataset.atDelivery || "[]");
    atDelivery.hidden = !asked.includes(picked()?.value || "");
  }
  if (!vat) return;
  const texts = JSON.parse(country.selectedOptions[0]?.dataset.vat || "{}");
  const text = texts[picked()?.value || ""];
  const reverseCharge = !!vatNumber && vatNumber.value.trim() !== "" && country.value !== "FR";
  vat.hidden = !text || reverseCharge;
  vat.textContent = text ? `(${text})` : "";
}

// Shows the methods that ship to the country (keeping the one picked when
// it still does) and prices the order with the one picked.
function showShipping() {
  if (methods.length) {
    for (const method of methods) {
      const countries = method.dataset.countries;
      const ships = !countries || countries.split(" ").includes(country.value);
      method.disabled = !ships;
      method.closest("label").hidden = !ships;
    }
    if (!picked()) {
      const first = methods.find((method) => !method.disabled);
      if (first) first.checked = true;
    }
  }
  const method = picked();
  if (noShipping) noShipping.hidden = !methods.length || !!method;
  const total = goods + (method ? Number(method.dataset.amount) : 0);
  // Written by the server, the way the shop writes its prices.
  const totalText = method ? method.dataset.total : form.dataset.goodsTotal;
  if (shippingLine && methods.length) shippingLine.textContent = method ? method.dataset.price : "—";
  totalLine.textContent = totalText;
  if (placeTotal) placeTotal.textContent = totalText;
  form.elements.expected_total_cents.value = total;
  form.dataset.amount = total;
  if (elements && total > 0) elements.update({ amount: total });
  showVat();
}
// A country that pays other prices is priced first (see `reprice`); one
// that pays these says how long delivery takes there (see `retime`).
const paysOtherPrices = () => "elsewhere" in (country.selectedOptions[0]?.dataset || {});
country.addEventListener("change", () => {
  if (paysOtherPrices()) return reprice();
  showShipping();
  retime();
});

// The country's provinces, then the cities of the one picked, then the towns of
// that city, from AliExpress's own lists, as its own form asks; for a country
// without a list, and without this script, the lists stay hidden, send nothing,
// and the city is typed. Where the postal code names the province, as it is
// typed, the province is not asked for, though it is sent; the shopper picks it
// only where the code cannot say. Whatever is picked lands in the city's field,
// which is typed in only for a province without a list or for "Other", the
// list's own word for a town it does not have.
const provinceBox = form.querySelector("[data-province]");
const provinceLabel = form.querySelector("[data-province-label]");
const province = form.elements.region;
const cityLabel = form.querySelector("[data-city-label]");
const provinceWord = provinceLabel.textContent;
const cityWord = cityLabel.textContent;
const cityField = form.elements.city;
const cityPick = form.querySelector("[data-city-pick]");
const townBox = form.querySelector("[data-town]");
const townPick = form.querySelector("[data-town-pick]");
const communeHint = form.querySelector("[data-commune-hint]");
// Where the list below the province holds districts rather than towns, and
// AliExpress's own form leaves the town to the street's line.
const DISTRICT_LISTS = ["AT", "BE", "CH", "CZ", "EE", "LT"];
const postalCode = form.elements.postal_code;
let provincePicked = form.dataset.region || "";
let shownProvince = "";
let placesAsked = 0;
let cities = [];
const placeKey = (name) => name
  .replace(/ä/gi, "ae").replace(/ö/gi, "oe").replace(/ü/gi, "ue").replace(/ß/g, "ss")
  .normalize("NFD").replace(/\p{M}/gu, "").toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
function listPlaces(select, names, prompt) {
  select.replaceChildren(
    new Option(prompt, ""),
    ...names.map((name) => new Option(name === "Other" ? words.sayOther : name, name)),
  );
}
function typeCity() {
  cities = [];
  cityField.type = "text";
  cityField.removeAttribute("aria-label");
  cityLabel.htmlFor = cityField.id;
  cityLabel.textContent = cityWord;
  communeHint.hidden = true;
  cityPick.hidden = cityPick.disabled = true;
  townBox.hidden = townPick.disabled = true;
}
function hideProvince() {
  provinceBox.hidden = true;
  province.disabled = true;
  shownProvince = "";
  typeCity();
}
// Follows the city picked: its towns to pick from, or a town to type.
function showCityPicked() {
  const towns = cities.find((city) => city.name === cityPick.value)?.towns || [];
  const other = cityPick.value === "Other";
  cityField.type = other ? "text" : "hidden";
  if (other) cityField.setAttribute("aria-label", words.sayYourCity);
  else cityField.removeAttribute("aria-label");
  listPlaces(townPick, towns, words.sayChoose);
  townBox.hidden = townPick.disabled = !towns.length;
}
// Lists the cities, on the place already in the field when they have it: a
// saved address, or what was typed while the lists were on their way.
function listCities(answer, prompt) {
  cities = answer;
  const key = placeKey(cityField.value);
  const city = key && (cities.find((city) => placeKey(city.name) === key)
    || cities.find((city) => city.towns.some((town) => placeKey(town) === key)));
  const other = !city && key && cities.some((city) => city.name === "Other");
  listPlaces(cityPick, cities.map((city) => city.name), prompt);
  cityPick.value = city ? city.name : other ? "Other" : "";
  cityLabel.htmlFor = cityPick.id;
  const districts = DISTRICT_LISTS.includes(country.value);
  cityLabel.textContent = districts ? words.sayDistrict : cityWord;
  communeHint.hidden = !districts;
  cityPick.hidden = false;
  cityPick.disabled = !cities.length;
  showCityPicked();
  townPick.value = (city && city.towns.find((town) => placeKey(town) === key)) || "";
  if (!other && province.value) cityField.value = townPick.value || (city && !city.towns.length ? city.name : "");
}
async function showPlaces(postalChanged = false) {
  const asked = ++placesAsked;
  let places = { provinces: [], province: null, cities: [] };
  try {
    const query = new URLSearchParams({ country: country.value, postal_code: postalCode.value, province: provincePicked });
    const answer = await fetch(`${form.dataset.placesPath}?${query}`);
    if (answer.ok) places = await answer.json();
  } catch {}
  if (asked !== placesAsked) return;
  // An overseas department the shop names goes under its own name, at its price.
  if ([...country.options].some((option) => option.value === places.delivery_country)) {
    country.value = places.delivery_country;
    country.dispatchEvent(new Event("change"));
    return;
  }
  if (!places.provinces.length) return hideProvince();
  // A code naming a province takes over from the one picked or saved; one still
  // being typed changes nothing.
  if (places.province && provincePicked && places.province !== provincePicked) {
    provincePicked = "";
    return showPlaces(postalChanged);
  }
  const awaited = places.postal_code_awaited;
  if (postalChanged && awaited && province.value) return;
  // France's list holds its départements, not its régions.
  const french = country.value === "FR";
  provinceLabel.textContent = french ? words.sayDepartment : provinceWord;
  const current = provincePicked || places.province || "";
  // What was picked in another province is no place in this one.
  if (shownProvince && current !== shownProvince) cityField.value = "";
  shownProvince = current;
  listPlaces(province, places.provinces, words.sayChoose);
  province.value = places.provinces.includes(current) ? current : "";
  // Hidden and still empty, it must not hold the form back.
  province.disabled = awaited;
  provinceBox.hidden = awaited || !!places.province;
  if (awaited) listCities([], words.sayPostalFirst);
  else if (!province.value) listCities([], french ? words.sayDepartmentFirst : words.sayRegionFirst);
  else if (places.cities.length) listCities(places.cities, words.sayChoose);
  else typeCity();
}
province.addEventListener("change", () => {
  provincePicked = province.value;
  cityField.value = "";
  showPlaces();
});
cityPick.addEventListener("change", () => {
  showCityPicked();
  const hasTowns = !townBox.hidden;
  cityField.value = hasTowns || cityPick.value === "Other" ? "" : cityPick.value;
  if (cityPick.value === "Other") cityField.focus();
});
townPick.addEventListener("change", () => { cityField.value = townPick.value; });
function placesOfCountry() {
  provincePicked = "";
  if (!cityPick.hidden) cityField.value = "";
  hideProvince();
  showPlaces();
}
country.addEventListener("change", placesOfCountry);
let postalAsked = postalCode.value;
let postalTyped;
function postalChanged() {
  clearTimeout(postalTyped);
  if (postalCode.value === postalAsked) return;
  postalAsked = postalCode.value;
  showPlaces(true);
}
postalCode.addEventListener("input", () => {
  clearTimeout(postalTyped);
  postalTyped = setTimeout(postalChanged, 300);
});
postalCode.addEventListener("change", postalChanged);
showPlaces();

form.addEventListener("change", (event) => {
  if (event.target.name === "shipping_method") showShipping();
});
vatNumber?.addEventListener("input", showVat);

// The shop's shipping methods as Express Checkout offers them; none when
// shipping is included.
let rates = JSON.parse(form.dataset.shipping || "[]");
const allRates = () => rates.map(({ id, displayName, amount }) => ({ id, displayName, amount }));
const ratesTo = (code) => rates
  .filter((rate) => !rate.countries.length || rate.countries.includes(code))
  .map(({ id, displayName, amount }) => ({ id, displayName, amount }));

// The billing fields count only while the box is ticked: a disabled
// fieldset is neither checked nor sent.
const billing = form.querySelector("[data-billing]");
const billingDifferent = form.elements.billing_different;
function showBilling() {
  billing.hidden = !billingDifferent.checked;
  billing.disabled = !billingDifferent.checked;
}
billingDifferent.addEventListener("change", showBilling);

// The wallet's billing address, when it is not the delivery one.
function walletBilling(billing, shipping) {
  const at = billing.address, to = shipping.address || {};
  if (!at?.line1) return null;
  const same = (a, b) => (a || "").trim().toLowerCase() === (b || "").trim().toLowerCase();
  return ["line1", "line2", "postal_code", "city", "country"]
    .every((key) => same(at[key], to[key])) ? null : at;
}

function fail(message) {
  error.textContent = message;
  error.hidden = false;
  button.disabled = false;
}

const key = form.dataset.publishableKey;
let stripe = null;
let elements = null;
if (key && window.Stripe) {
  stripe = Stripe(key);
  // The money is only held when the shopper pays with a method that can
  // hold it, and taken once the shop has the goods: the payment the
  // dashboard opens says so method by method, which this form has no word
  // for. The methods the dashboard leaves out are left out here too.
  elements = stripe.elements({
    mode: "payment",
    amount: Number(form.dataset.amount),
    currency: form.dataset.currency,
    excludedPaymentMethodTypes: form.dataset.leftOut.split(","),
  });
  // The details and the address are asked above: Stripe's form asks
  // nothing again (no second country), and they are handed to it below.
  // Link's "save my information" box would ask the e-mail, phone and name
  // a third time: left out too.
  elements
    .create("payment", { fields: { billingDetails: "never" }, wallets: { link: "never" } })
    .mount("#payment-element");
  const express = elements.create("expressCheckout", { buttonHeight: 44 });
  express.mount("#express-checkout");
  express.on("ready", ({ availablePaymentMethods }) => {
    if (availablePaymentMethods) document.querySelector("[data-express]").hidden = false;
  });
  express.on("click", (event) => event.resolve({
    emailRequired: true,
    phoneNumberRequired: true,
    shippingAddressRequired: true,
    // A whole address, else wallets hand only its country and postal code.
    billingAddressRequired: true,
    // A wallet's sheet cannot be priced again: only where these prices hold.
    allowedShippingCountries: [...country.options]
      .filter((option) => !("elsewhere" in option.dataset))
      .map((option) => option.value),
    // Before the wallet's address is known: those that ship to the form's
    // country, else all of them.
    shippingRates: rates.length
      ? (ratesTo(country.value).length ? ratesTo(country.value) : allRates())
      : [{ id: "standard", displayName: words.sayStandardShipping, amount: 0 }],
  }));
  // Only the methods that ship to the wallet's address, priced in.
  express.on("shippingaddresschange", (event) => {
    if (!rates.length) { event.resolve(); return; }
    const here = ratesTo(event.address.country);
    if (!here.length) { event.reject(); return; }
    elements.update({ amount: goods + here[0].amount });
    event.resolve({ shippingRates: here });
  });
  express.on("shippingratechange", (event) => {
    if (rates.length) elements.update({ amount: goods + event.shippingRate.amount });
    event.resolve();
  });
  express.on("confirm", async (event) => {
    const billing = event.billingDetails || {};
    const shipping = event.shippingAddress || {};
    const address = shipping.address || {};
    const fill = (name, value) => { if (value) form.elements[name].value = value; };
    fill("email", billing.email);
    fill("name", shipping.name || billing.name);
    fillPhone(billing.phone);
    fill("line1", address.line1);
    fill("line2", address.line2);
    fill("postal_code", address.postal_code);
    fill("city", address.city);
    fill("country", address.country);
    // A wallet's address has no province picked from the list.
    placesAsked++;
    hideProvince();
    // Billed elsewhere when the wallet says so; else at the delivery address.
    const other = walletBilling(billing, shipping);
    billingDifferent.checked = !!other;
    showBilling();
    if (other) {
      fill("billing_name", billing.name || shipping.name);
      for (const key of ["line1", "line2", "postal_code", "city", "country"]) {
        form.elements[`billing_${key}`].value = other[key] || "";
      }
    }
    const rate = methods.find((method) => method.value === event.shippingRate?.id);
    if (rate) rate.checked = true;
    showShipping();
    if (!(await pay())) event.paymentFailed({ reason: "fail" });
  });
}

// Prices the page for the country picked, which pays other prices than it
// shows: this page is asked for again with the country in its address,
// which the browser keeps from then on as the country chooser's would, and
// what the answer prices takes the place of what stood: the cart, the
// offers, the shipping methods, the VAT of each country, and what Stripe's
// form charges, in what currency. What was typed stays. The answer is
// another page when the cart cannot be ordered as that country prices it
// (something in it is not sold there): the country goes back to the one
// the page is priced for, and the browser is told so again.
const repriced = form.querySelector("[data-checkout-repriced]");
const say = (sentence, name) => sentence.replace("{country}", () => name);
let pricedCountry = country.value;
let repricing = 0;
async function priced(code) {
  try {
    const answer = await fetch(`${location.pathname}?country=${encodeURIComponent(code)}`, {
      headers: { accept: "text/html" },
    });
    if (!answer.ok) return null;
    return new DOMParser().parseFromString(await answer.text(), "text/html");
  } catch {
    return null;
  }
}
// Says how long delivery takes to the country picked, which pays the
// prices shown, in a shop that gives some country a time of its own: this
// page is asked for again for that country, as `reprice` asks, and only
// its delivery time takes the place of what stood. The order keeps the
// time of the country it is delivered to: the page says it beforehand.
let timedFor = form.dataset.timedFor;
async function retime() {
  const wanted = country.value;
  if (!("deliveryFollows" in form.dataset) || wanted === timedFor) return;
  const asked = ++repricing;
  const page = await priced(wanted);
  if (asked !== repricing) return;
  // A pricing this one overtook left the button off.
  button.disabled = false;
  if (!page?.querySelector("[data-checkout-form]")) return;
  for (const part of ["[data-checkout-delivery-label]", "[data-checkout-delivery]"]) {
    const fresh = page.querySelector(part);
    if (fresh) document.querySelector(part)?.replaceWith(document.adoptNode(fresh));
  }
  timedFor = wanted;
}
async function reprice() {
  const wanted = country.value;
  const name = country.selectedOptions[0].textContent;
  const asked = ++repricing;
  // Nothing is paid at prices on their way out.
  button.disabled = true;
  error.hidden = true;
  const page = await priced(wanted);
  if (asked !== repricing) return;
  const next = page?.querySelector("[data-checkout-form]");
  if (!next) {
    await priced(form.dataset.pricedFor || "none");
    if (asked !== repricing) return;
    const back = [...country.options]
      .find((option) => option.value === pricedCountry && !("elsewhere" in option.dataset));
    if (back) {
      country.value = pricedCountry;
      showShipping();
      placesOfCountry();
    }
    repriced.textContent = page ? say(words.sayNotSold, name) : words.sayFailed;
    repriced.hidden = false;
    button.disabled = false;
    timedFor = form.dataset.pricedFor || "";
    retime();
    return;
  }
  const method = picked() ? picked().value : "";
  for (const part of ["[data-checkout-summary]", "[data-shipping-methods]", "[data-offers-slot]", "[data-offer-forms]"]) {
    const fresh = page.querySelector(part);
    if (fresh) document.querySelector(part)?.replaceWith(document.adoptNode(fresh));
  }
  // The countries, each with its VAT line, and which pay other prices now.
  const options = [...next.elements.country.options];
  const fallback = next.elements.country.value;
  country.replaceChildren(...options.map((option) => document.adoptNode(option)));
  country.value = options.some((option) => option.value === wanted) ? wanted : fallback;
  for (const key of ["amount", "goods", "goodsTotal", "shipping", "currency", "pricedFor"]) {
    form.dataset[key] = next.dataset[key];
  }
  goods = Number(form.dataset.goods);
  rates = JSON.parse(form.dataset.shipping || "[]");
  vat = document.querySelector("[data-checkout-vat]");
  atDelivery = document.querySelector("[data-checkout-at-delivery]");
  shippingLine = document.querySelector("[data-checkout-shipping]");
  totalLine = document.querySelector("[data-checkout-total]");
  methods = [...form.querySelectorAll("input[name=shipping_method]")];
  noShipping = form.querySelector("[data-no-shipping]");
  // The method picked before, when the country has it too.
  const kept = methods.find((candidate) => candidate.value === method);
  if (kept) kept.checked = true;
  if (elements) elements.update({ currency: form.dataset.currency, amount: Number(form.dataset.amount) });
  showShipping();
  // The country chooser at the foot of the page says the same.
  const chooser = document.querySelector("#chosen-country");
  if (chooser && [...chooser.options].some((option) => option.value === country.value)) {
    chooser.value = country.value;
    chooser.form.dataset.countryChooser = country.value;
  }
  if (country.value !== wanted) placesOfCountry();
  pricedCountry = country.value;
  timedFor = wanted;
  retime();
  repriced.textContent = say(words.sayRepriced, country.selectedOptions[0].textContent);
  repriced.hidden = false;
  button.disabled = false;
}
// A page that opens on a country it is not priced for (nothing ships where
// it is): priced for that one at once.
if (paysOtherPrices()) reprice();
else retime();

// The phone's two fields: the calling code picked and the national number.
// A wallet hands a whole number (+33612345678): split on the code it
// starts with; one it does not know is kept as typed.
const phoneBox = form.querySelector("[data-phone]");
const phoneCode = form.elements.phone_code;
const phoneNumber = form.elements.phone_number;
function fillPhone(whole) {
  if (!whole) return;
  const digits = whole.replace(/[^\d+]/g, "");
  const codes = [...phoneCode.options].map((option) => option.value).sort((a, b) => b.length - a.length);
  const code = digits.startsWith("+") ? codes.find((c) => digits.startsWith("+" + c)) : null;
  if (code) {
    phoneCode.value = code;
    phoneNumber.value = digits.slice(code.length + 1);
    showPhoneCountry();
  } else {
    phoneNumber.value = whole;
  }
}
// The phone as the server composes it: "+33 6 12 34 56 78", the trunk 0
// dropped (Italy keeps it), a number typed international kept whole.
function phoneText() {
  let national = phoneNumber.value.trim();
  if (!national) return "";
  if (national.startsWith("+") || national.startsWith("00")) return national;
  const code = phoneCode.value;
  if (national.startsWith("0") && code !== "39") national = national.slice(1).trim();
  return `+${code} ${national}`.trim();
}

// The select, kept for a page without script and as wide as the button
// that takes its place (so nothing moves), becomes a button showing the flag and code, opening a searchable list
// of every country: its flag, its name in the shopper's language (the
// browser knows it from the code) and its code, the one picked ticked.
const flagOf = (iso) => [...iso].map((c) => String.fromCodePoint(0x1f1e6 + c.charCodeAt(0) - 65)).join("");
let regionName = (iso) => iso;
try {
  const names = new Intl.DisplayNames([language], { type: "region" });
  regionName = (iso) => names.of(iso) || iso;
} catch {}
const plain = (text) => text.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
const phoneCountries = [...phoneCode.options]
  .map((option) => ({ option, iso: option.dataset.iso, dial: option.value, name: regionName(option.dataset.iso) }))
  .sort((a, b) => a.name.localeCompare(b.name, language));
const pickedCountry = () => phoneCode.selectedOptions[0]?.dataset.iso || "";
const picker = document.createElement("div");
picker.className = "phone-picker";
picker.innerHTML = `
  <button type="button" class="phone-country" aria-haspopup="dialog" aria-expanded="false">
    <span class="phone-flag"></span> <span class="phone-dial"></span>
  </button>
  <div class="phone-dialog" role="dialog" aria-modal="true" hidden>
    <input type="search" class="phone-search" role="combobox" aria-expanded="true" aria-autocomplete="list" aria-controls="phone-country-list" autocomplete="off">
    <p class="phone-none" hidden></p>
    <ul class="phone-list" id="phone-country-list" role="listbox"></ul>
  </div>`;
const phoneButton = picker.querySelector(".phone-country");
const phoneDialog = picker.querySelector(".phone-dialog");
const phoneSearch = picker.querySelector(".phone-search");
const phoneNone = picker.querySelector(".phone-none");
const phoneList = picker.querySelector(".phone-list");
const dialWord = phoneCode.getAttribute("aria-label");
phoneButton.setAttribute("aria-label", dialWord);
phoneDialog.setAttribute("aria-label", dialWord);
phoneSearch.placeholder = words.sayFind;
phoneSearch.setAttribute("aria-label", words.sayFindCountry);
phoneNone.textContent = words.sayNoCountry;
phoneList.setAttribute("aria-label", words.sayDialCountries);
let shown = [];
let highlighted = -1;
function showPhoneCountry() {
  const iso = pickedCountry();
  phoneButton.querySelector(".phone-flag").textContent = flagOf(iso);
  phoneButton.querySelector(".phone-dial").textContent = `+${phoneCode.value}`;
  phoneButton.setAttribute("aria-label", words.sayDialOf
    .replace("{country}", () => regionName(iso)).replace("{dial}", () => phoneCode.value));
}
function highlight(index) {
  const items = [...phoneList.children];
  items.forEach((item, i) => item.classList.toggle("highlight", i === index));
  highlighted = index;
  const item = items[index];
  if (item) {
    phoneSearch.setAttribute("aria-activedescendant", item.id);
    item.scrollIntoView({ block: "nearest" });
  } else {
    phoneSearch.removeAttribute("aria-activedescendant");
  }
}
function renderPhoneList(query) {
  const q = plain(query.trim());
  const digits = q.replace(/^\+/, "");
  shown = phoneCountries.filter(({ iso, dial, name }) =>
    !q || plain(name).includes(q) || iso.toLowerCase() === q || (digits && dial.startsWith(digits)));
  const picked = pickedCountry();
  phoneList.replaceChildren(...shown.map(({ iso, dial, name }) => {
    const item = document.createElement("li");
    item.id = `phone-country-${iso.toLowerCase()}`;
    item.setAttribute("role", "option");
    item.setAttribute("aria-selected", String(iso === picked));
    item.dataset.iso = iso;
    item.innerHTML = `<span class="phone-flag"></span><span class="phone-name"></span><span class="phone-dial"></span><span class="phone-check" aria-hidden="true">✓</span>`;
    item.querySelector(".phone-flag").textContent = flagOf(iso);
    item.querySelector(".phone-name").textContent = name;
    item.querySelector(".phone-dial").textContent = `(+${dial})`;
    return item;
  }));
  phoneNone.hidden = shown.length > 0;
  highlight(shown.length ? Math.max(0, shown.findIndex(({ iso }) => iso === picked && !q)) : -1);
}
function openPhonePicker() {
  phoneSearch.value = "";
  renderPhoneList("");
  phoneDialog.hidden = false;
  phoneButton.setAttribute("aria-expanded", "true");
  phoneSearch.focus();
}
function closePhonePicker(refocus) {
  phoneDialog.hidden = true;
  phoneButton.setAttribute("aria-expanded", "false");
  if (refocus) phoneButton.focus();
}
function choosePhoneCountry(iso) {
  const country = phoneCountries.find((c) => c.iso === iso);
  if (!country) return;
  country.option.selected = true;
  showPhoneCountry();
  closePhonePicker(false);
  phoneNumber.focus();
}
phoneButton.addEventListener("click", () => (phoneDialog.hidden ? openPhonePicker() : closePhonePicker(true)));
phoneSearch.addEventListener("input", () => renderPhoneList(phoneSearch.value));
phoneSearch.addEventListener("keydown", (event) => {
  if (event.key === "ArrowDown") { event.preventDefault(); highlight(Math.min(highlighted + 1, shown.length - 1)); }
  else if (event.key === "ArrowUp") { event.preventDefault(); highlight(Math.max(highlighted - 1, 0)); }
  else if (event.key === "Enter") { event.preventDefault(); if (shown[highlighted]) choosePhoneCountry(shown[highlighted].iso); }
  else if (event.key === "Escape") { event.preventDefault(); closePhonePicker(true); }
});
phoneList.addEventListener("click", (event) => {
  const item = event.target.closest("[data-iso]");
  if (item) choosePhoneCountry(item.dataset.iso);
});
document.addEventListener("click", (event) => {
  if (!phoneDialog.hidden && !picker.contains(event.target)) closePhonePicker(false);
});
phoneCode.hidden = true;
phoneBox.prepend(picker);
showPhoneCountry();

// What Stripe's form was told not to ask, from the form's own fields: every
// one of them, as "never" requires.
// The address is the billing one when the shopper gave one.
function billingDetails() {
  const value = (name) => form.elements[name].value.trim();
  const at = billingDifferent.checked ? "billing_" : "";
  return {
    name: value(`${at}name`),
    email: value("email"),
    phone: phoneText(),
    address: {
      line1: value(`${at}line1`),
      line2: value(`${at}line2`),
      city: value(`${at}city`),
      postal_code: value(`${at}postal_code`),
      state: "",
      country: value(`${at}country`),
    },
  };
}

// Resolves false when the shopper stays on the page.
async function pay() {
  error.hidden = true;
  button.disabled = true;
  try {
    if (elements) {
      const { error: invalid } = await elements.submit();
      if (invalid) { fail(invalid.message); return false; }
    }
    const response = await fetch(form.dataset.startPath, {
      method: "POST",
      body: new URLSearchParams(new FormData(form)),
      headers: { accept: "application/json" },
    });
    const answer = await response.json();
    if (answer.redirect) { location.assign(answer.redirect); return true; }
    if (answer.error) { fail(answer.error); return false; }
    // Payments were set up while the page was open: it loads them.
    if (!stripe) { location.reload(); return true; }
    const { error: refused } = await stripe.confirmPayment({
      elements,
      clientSecret: answer.client_secret,
      confirmParams: {
        return_url: new URL(form.dataset.returnPath, location.href).href,
        payment_method_data: { billing_details: billingDetails() },
      },
    });
    // Only reached when the payment could not be confirmed; otherwise the
    // browser is on its way to the return page.
    fail(refused.message);
    return false;
  } catch {
    fail(words.sayFailed);
    return false;
  }
}

form.addEventListener("submit", (event) => {
  event.preventDefault();
  pay();
});
"##;

#[topcoat::router::query_params(error = bad_request)]
struct CheckoutQuery {
    error: Option<String>,
    /// A saved address of the signed-in shopper to ship to.
    address: Option<String>,
    /// A saved address of the signed-in shopper to bill to.
    billing: Option<String>,
}

pub fn checkout_url(cx: &Cx, error: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Link<'a> {
        error: Option<&'a str>,
    }
    href!(index).query(Link { error }).resolve(cx)
}

/// The checkout, shipping and billing to saved addresses.
fn saved_url(cx: &Cx, address: Option<&str>, billing: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Link<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        address: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        billing: Option<&'a str>,
    }
    href!(index).query(Link { address, billing }).resolve(cx)
}

/// `dont 9,97€ TVA FR 20 %`, `incl. €9.97 VAT FR 20%`: the amount and the
/// rate as the visitor's language writes them.
fn vat_text(cx: &Cx, estimate: &VatEstimate) -> String {
    let language = timada_storefront::spoken(cx);
    let label = match estimate.rate_bps {
        Some(rate) => t!(
            checkout_vat_label,
            country: &estimate.country,
            rate: timada_storefront::write_rate(&language, rate)
        ),
        None => t!(checkout_vat_label_rates, country: &estimate.country),
    };
    t!(checkout_vat_included, amount: estimate.amount(), label: label.resolve(cx))
        .resolve(cx)
        .into_owned()
}

/// `Ada L.` as `AL`.
fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|word| word.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

#[page]
pub async fn index(cx: &Cx) -> Result<impl View> {
    let query = query_params::<CheckoutQuery>(cx)?;
    // Nothing to order (or something off sale to remove first): the cart.
    let cart = current_cart(cx)
        .await?
        .filter(|cart| cart.can_check_out())
        .ok_or_redirect(cart_url(cx, None))?;
    let nav = menu(cx).await?;
    let setup = payment_setup(cx).await?;
    let reviews = recent_reviews(cx, REVIEWS_SHOWN).await?;
    let business = accepts_business_buyers(cx).await?;
    let accounts = accounts_enabled(cx);
    let shopper = if accounts {
        signed_in(cx).await.cloned()
    } else {
        None
    };
    let CheckoutOpening {
        draft,
        shipping_to,
        billing_to,
        country,
        phone_number,
        phone_country,
        billing_country,
        shipping,
        ..
    } = CheckoutOpening::of(
        &cart,
        checkout_draft(cx),
        shopper.as_ref(),
        business,
        query.address.as_deref(),
        query.billing.as_deref(),
        // Where the visitor chose to be priced for, when they did.
        timada_storefront::browser::shopper_country(cx)
            .and_then(|country| timada_storefront::known_country(&country))
            .unwrap_or(DEFAULT_COUNTRY),
    );
    // A shop that prices countries apart prices the page again for a
    // country that pays other prices, once it is picked.
    let elsewhere = !cart.markets.is_empty();
    // And one that gives some country a delivery time of its own says the
    // time of the country picked: the cart was asked for the visitor's.
    let timed_for = timada_storefront::browser::shopper_country(cx);
    let delivery_follows = timada_storefront::delivery_follows_country(cx).await?;
    let sign_in = sign_in_url(cx, Some(&href!(index).resolve(cx)), None);
    let currency = cart.currency.clone().unwrap_or_default();
    let bills_elsewhere = draft.bills_elsewhere();
    let shipping_text = match &shipping {
        Some(option) => option.price(),
        None if cart.shipping_required => "—".to_owned(),
        None => t!(checkout_shipping_free).resolve(cx).into_owned(),
    };
    // What the VAT line says for each country and shipping method (`""`
    // for none), for the page's script to switch.
    let billing_countries: Vec<(&str, Cow<'static, str>)> = countries_for(&cart.shipping_options)
        .map(|code| (code, country_name(cx, code)))
        .collect();
    let countries: Vec<(&str, Cow<'static, str>, String, bool, String)> = cart
        .delivery_countries()
        .map(|code| {
            // Priced for elsewhere, these amounts say nothing of its VAT.
            let apart = cart.priced_apart_in(code);
            let mut texts = serde_json::Map::new();
            // The shipping methods (none is `""`) the total is paid with
            // while taxes are still asked for at delivery.
            let mut at_delivery = Vec::new();
            for option in std::iter::once(None)
                .chain(cart.shipping_options_to(code).map(Some))
                .filter(|_| !apart)
            {
                if cart.taxed_at_delivery(code, option) {
                    at_delivery.push(serde_json::Value::from(
                        option.map(|option| option.id.clone()).unwrap_or_default(),
                    ));
                }
                if let Some(estimate) = cart.vat_estimate_with(code, option) {
                    texts.insert(
                        option.map(|option| option.id.clone()).unwrap_or_default(),
                        vat_text(cx, &estimate).into(),
                    );
                }
            }
            (
                code,
                country_name(cx, code),
                serde_json::Value::Object(texts).to_string(),
                apart,
                serde_json::Value::Array(at_delivery).to_string(),
            )
        })
        .collect();
    let vat = cart
        .vat_estimate_with(&country, shipping.as_ref())
        .as_ref()
        .map(|estimate| vat_text(cx, estimate))
        .filter(|_| draft.vat_number.trim().is_empty() || country == "FR");
    let at_delivery = cart.taxed_at_delivery(&country, shipping.as_ref());
    let total_cents = cart.total_with(shipping.as_ref());
    let total = cart.total_with_label(shipping.as_ref()).unwrap_or_default();
    // The total without shipping, for the script when no method ships to
    // the country picked.
    let goods_total = cart.total().unwrap_or_default();
    let rates = express_rates(&cart);
    // The offers the shopper may add, among the products this site sells.
    let offers: Vec<OfferView> = cart
        .offers
        .iter()
        .filter(|offer| offer.slug.is_some())
        .cloned()
        .collect();
    let back_to_cart = href!(crate::app::cart::index).resolve(cx);
    let publishable_key = setup
        .as_ref()
        .map(|setup| setup.publishable_key.clone())
        .unwrap_or_default();

    let events = timada_storefront::checkout_events(cx, &cart).await?;
    let title = t!(checkout_title).resolve(cx);

    Ok(view! {
        document(
            title: &title,
            nav: &nav,
            no_drawer: true,
            events: Some(&events),
            <div class="wrap">
                <ol class="steps" aria-label=(t!(checkout_steps))>
                    <li class="done"><a href=(&back_to_cart)>(t!(shell_cart))</a></li>
                    <li aria-current="step">(t!(checkout_step_delivery))</li>
                    <li>(t!(checkout_step_confirmation))</li>
                </ol>
                <h1 class="vh">(t!(checkout_title))</h1>
                if let Some(code) = query.error.as_deref() {
                    <p class="notice" role="alert">(say(code))</p>
                }
                <div class="checkout-grid">
                    <aside class="checkout-aside" aria-label=(t!(checkout_summary_label))>
                        <section class="card summary" data-checkout-summary="">
                            <h2>(t!(checkout_cart_title))</h2>
                            <ul class="lines">
                                for line in &cart.lines {
                                    summary_line(line: line, currency: &currency, back: "checkout")
                                }
                            </ul>
                            <details class="promo" open=(cart.discount_code.is_some())>
                                <summary>(t!(checkout_promo_prompt))</summary>
                                <form class="discount" method="post" action=(href!(discount::discount))>
                                    <input type="hidden" name="back" value="checkout">
                                    if let Some(code) = &cart.discount_code {
                                        <span>(t!(checkout_promo_applied)) " " <code>(code)</code></span>
                                        <button name="remove" value="1">(t!(checkout_promo_remove))</button>
                                    } else {
                                        <label>
                                            <span class="vh">(t!(checkout_promo_code))</span>
                                            <input type="text" name="code" maxlength="32" autocomplete="off" placeholder=(t!(checkout_promo_code.placeholder))>
                                        </label>
                                        <button>(t!(checkout_promo_apply))</button>
                                    }
                                </form>
                                if let Some(refused) = cart.discount_refused {
                                    <p class="notice" data-discount-refused=(refused)>(say(refused))</p>
                                }
                            </details>
                            <dl class="totals">
                                <dt>(t!(checkout_subtotal))</dt>
                                <dd data-checkout-subtotal="">(cart.subtotal().unwrap_or_default())</dd>
                                if let (Some(discount), Some(amount)) = (&cart.discount, cart.discount_amount()) {
                                    <dt>(t!(checkout_promo_code)) " " <code>(&discount.code)</code></dt>
                                    <dd data-checkout-discount=(&discount.code)>(amount)</dd>
                                }
                                <dt>(t!(checkout_shipping))</dt>
                                <dd data-checkout-shipping="">(&shipping_text)</dd>
                                // Always there, for the script to say the
                                // time of the country picked (`retime`).
                                <dt data-checkout-delivery-label="" hidden=(cart.delivery_window.is_none())>(t!(checkout_delivery_time))</dt>
                                <dd data-checkout-delivery="" hidden=(cart.delivery_window.is_none())>
                                    if let Some(days) = cart.delivery_window { (crate::app::delivery_days(days)) }
                                </dd>
                                <dt class="total">(t!(checkout_total))</dt>
                                <dd class="total">
                                    <strong class="price" data-checkout-total="">(&total)</strong>
                                    <small data-checkout-vat="" hidden=(vat.is_none())>
                                        if let Some(vat) = &vat { "(" (vat) ")" }
                                    </small>
                                    // Always there, for the script to show
                                    // for the country and the method picked.
                                    <p class="hint" data-checkout-at-delivery="" hidden=(!at_delivery)>(t!(checkout_tax_at_delivery))</p>
                                </dd>
                            </dl>
                        </section>
                        <section class="reassure">
                            <h2>(t!(checkout_trust_title))</h2>
                            <ul>
                                <li>(t!(checkout_trust_tracking))</li>
                                <li>(t!(checkout_trust_refund))</li>
                                <li>(t!(checkout_trust_service))</li>
                                <li>(t!(reassure_payment_title))</li>
                            </ul>
                        </section>
                        if !reviews.is_empty() {
                            <section class="reviews-aside" data-checkout-reviews="">
                                <h2>(t!(checkout_reviews_title))</h2>
                                for review in &reviews {
                                    <figure class="review">
                                        <figcaption>
                                            <span class="avatar" aria-hidden="true">(initials(&review.author_name))</span>
                                            <span>(&review.author_name)</span>
                                        </figcaption>
                                        <div class="rating" aria-label=(t!(rating_of_five, rating: review.rating))>(review.stars())</div>
                                        if let Some(title) = &review.title { <strong>(title)</strong> }
                                        <blockquote>(&review.body)</blockquote>
                                    </figure>
                                }
                            </section>
                        }
                    </aside>

                    <div class="checkout-main">
                        if let Some(shopper) = &shopper {
                            <p class="returning" data-signed-in="">(t!(checkout_signed_in_as)) " " <strong>(&shopper.email)</strong></p>
                        } else if accounts {
                            <p class="returning" data-returning="">
                                (t!(checkout_returning)) " " <a href=(&sign_in)>(t!(checkout_returning_sign_in))</a>
                            </p>
                        }
                        if setup.is_some() {
                            <section class="express" data-express="" hidden="" aria-label=(t!(checkout_express))>
                                <h2>(t!(checkout_express))</h2>
                                <div id="express-checkout"></div>
                                <p class="or"><span>(t!(checkout_express_or))</span></p>
                            </section>
                        }
                        <form class="checkout" method="post" action=(href!(place)) data-checkout-form=""
                            data-start-path=(href!(start::start)) data-return-path=(href!(complete::index))
                            data-publishable-key=(&publishable_key) data-amount=(total_cents)
                            data-left-out=(timada_storefront::payments_left_out())
                            data-goods=(cart.total_cents) data-goods-total=(&goods_total) data-shipping=(&rates)
                            data-currency=(currency.to_lowercase())
                            data-priced-for=(cart.priced_for.as_deref().unwrap_or_default())
                            data-timed-for=(timed_for.as_deref().unwrap_or_default())
                            data-delivery-follows=(delivery_follows.then_some("true"))
                            data-say-repriced=(t!(checkout_repriced, country: "{country}"))
                            data-say-not-sold=(t!(checkout_not_sold_there, country: "{country}"))
                            data-places-path=(href!(places::places)) data-region=(&draft.region)
                            data-say-choose=(t!(checkout_place_choose)) data-say-other=(t!(checkout_place_other))
                            data-say-your-city=(t!(checkout_city_typed)) data-say-district=(t!(checkout_district))
                            data-say-department=(t!(checkout_department))
                            data-say-postal-first=(t!(checkout_place_postal_first))
                            data-say-department-first=(t!(checkout_place_department_first))
                            data-say-region-first=(t!(checkout_place_region_first))
                            data-say-standard-shipping=(t!(checkout_shipping_standard))
                            data-say-dial-of=(t!(checkout_phone_dial_of, country: "{country}", dial: "{dial}"))
                            data-say-find=(t!(checkout_phone_search)) data-say-find-country=(t!(checkout_phone_search.label))
                            data-say-no-country=(t!(checkout_phone_no_country))
                            data-say-dial-countries=(t!(checkout_phone_countries))
                            data-say-failed=(t!(checkout_pay_failed))>
                            <input type="hidden" name="expected_total_cents" value=(total_cents)>
                            <section class="card">
                                <h2>(t!(checkout_details_title))</h2>
                                <label for="checkout-email">(t!(checkout_email))</label>
                                <input id="checkout-email" name="email" type="email" required="" autocomplete="email" value=(&draft.email) readonly=(shopper.is_some())>
                                <label for="checkout-name">(t!(checkout_name))</label>
                                <input id="checkout-name" name="name" required="" autocomplete="name" value=(&draft.name)>
                                <label for="checkout-phone">(t!(checkout_phone))</label>
                                <div class="phone" data-phone="">
                                    <select id="checkout-phone-code" name="phone_code" aria-label=(t!(checkout_phone_dial)) autocomplete="tel-country-code">
                                        for (dial_country, dial) in timada_storefront::DIAL_CODES {
                                            <option value=(dial) data-iso=(dial_country) selected=(*dial_country == phone_country)>(timada_storefront::flag(dial_country)) " +" (dial)</option>
                                        }
                                    </select>
                                    <input id="checkout-phone" name="phone_number" type="tel" required="" autocomplete="tel-national" value=(&phone_number)>
                                </div>
                            </section>
                            <section class="card">
                                <h2>(t!(checkout_address_title))</h2>
                                if let Some(shopper) = shopper.as_ref().filter(|shopper| !shopper.addresses.is_empty()) {
                                    <ul class="saved" data-saved-addresses="">
                                        for saved in &shopper.addresses {
                                            <li data-saved-address=(&saved.address.city) data-current=(shipping_to.as_deref() == Some(saved.id.as_str()))
                                                data-billing-current=(billing_to.as_deref() == Some(saved.id.as_str()))>
                                                (&saved.address.name) ", " (&saved.address.line1) ", "
                                                (&saved.address.postal_code) " " (&saved.address.city) " "
                                                <a href=(saved_url(cx, Some(&saved.id), billing_to.as_deref()))>(t!(checkout_saved_ship_here))</a> " "
                                                <a href=(saved_url(cx, shipping_to.as_deref(), Some(&saved.id))) data-bill-here="">(t!(checkout_saved_bill_here))</a>
                                            </li>
                                        }
                                    </ul>
                                }
                                <label for="checkout-line1">(t!(checkout_line1))</label>
                                <input id="checkout-line1" name="line1" required="" autocomplete="address-line1" aria-describedby="checkout-commune-hint" value=(&draft.line1)>
                                <p class="hint" id="checkout-commune-hint" data-commune-hint="" hidden=(true)>(t!(checkout_commune_hint))</p>
                                <details class="more" open=(!draft.line2.is_empty())>
                                    <summary>(t!(checkout_line2_prompt))</summary>
                                    <label for="checkout-line2">(t!(checkout_line2))</label>
                                    <input id="checkout-line2" name="line2" autocomplete="address-line2" value=(&draft.line2)>
                                </details>
                                <div class="row">
                                    <span>
                                        <label for="checkout-country">(t!(checkout_country))</label>
                                        <select id="checkout-country" name="country" required="" autocomplete="country" aria-describedby=(elsewhere.then_some("checkout-elsewhere"))>
                                            for (code, name, text, apart, asked) in &countries {
                                                <option value=(*code) selected=(*code == country) data-vat=(text) data-at-delivery=(asked) data-elsewhere=(*apart)>(name.as_ref())</option>
                                            }
                                        </select>
                                        if elsewhere {
                                            <p class="hint" id="checkout-elsewhere" data-checkout-elsewhere="">(t!(checkout_elsewhere))</p>
                                        }
                                        <p class="notice" role="status" data-checkout-repriced="" hidden=""></p>
                                    </span>
                                    <span>
                                        <label for="checkout-postal-code">(t!(checkout_postal_code))</label>
                                        <input id="checkout-postal-code" name="postal_code" required="" autocomplete="postal-code" value=(&draft.postal_code)>
                                    </span>
                                </div>
                                <div class="row">
                                    <span data-province="" hidden=(true)>
                                        <label for="checkout-region" data-province-label="">(t!(checkout_province))</label>
                                        <select id="checkout-region" name="region" required="" autocomplete="address-level1" disabled=(true)></select>
                                    </span>
                                    <span>
                                        <label for="checkout-city" data-city-label="">(t!(checkout_city))</label>
                                        <select id="checkout-city-pick" data-city-pick="" required="" hidden=(true) disabled=(true)></select>
                                        <input id="checkout-city" name="city" required="" autocomplete="address-level2" value=(&draft.city)>
                                    </span>
                                    <span data-town="" hidden=(true)>
                                        <label for="checkout-town">(t!(checkout_town))</label>
                                        <select id="checkout-town" data-town-pick="" required="" disabled=(true)></select>
                                    </span>
                                </div>
                                if !cart.shipping_options.is_empty() || cart.shipping_required {
                                    <fieldset class="shipping-methods" data-shipping-methods="">
                                        <legend>(t!(checkout_shipping_method))</legend>
                                        for option in &cart.shipping_options {
                                            <label class="method" hidden=(!option.ships_to(&country))>
                                                <input type="radio" name="shipping_method" value=(&option.id)
                                                    data-amount=(option.amount_cents) data-price=(option.price())
                                                    data-total=(cart.total_with_label(Some(option)).unwrap_or_default())
                                                    data-countries=(option.countries.join(" "))
                                                    checked=(shipping.as_ref().is_some_and(|picked| picked.id == option.id))
                                                    disabled=(!option.ships_to(&country))>
                                                <span class="name">(&option.name)</span>
                                                <span class="price">(option.price())</span>
                                            </label>
                                        }
                                        <p class="notice" data-no-shipping="" hidden=(shipping.is_some())>(t!(checkout_no_shipping))</p>
                                    </fieldset>
                                }
                                if business {
                                    <label for="checkout-vat">(t!(checkout_vat_number))</label>
                                    <input id="checkout-vat" name="vat_number" autocomplete="off" placeholder="DE123456789" value=(&draft.vat_number)>
                                }
                                <label class="check">
                                    <input type="checkbox" name="billing_different" value="1" checked=(bills_elsewhere)>
                                    " " (t!(checkout_billing_different))
                                </label>
                                <fieldset class="billing" data-billing="" hidden=(!bills_elsewhere) disabled=(!bills_elsewhere)>
                                    <legend class="vh">(t!(checkout_billing_title))</legend>
                                    <label for="billing-name">(t!(checkout_billing_name))</label>
                                    <input id="billing-name" name="billing_name" required="" autocomplete="billing name" value=(&draft.billing_name)>
                                    <label for="billing-line1">(t!(checkout_billing_line1))</label>
                                    <input id="billing-line1" name="billing_line1" required="" autocomplete="billing address-line1" value=(&draft.billing_line1)>
                                    <label for="billing-line2">(t!(checkout_billing_line2))</label>
                                    <input id="billing-line2" name="billing_line2" autocomplete="billing address-line2" value=(&draft.billing_line2)>
                                    <div class="row">
                                        <span>
                                            <label for="billing-city">(t!(checkout_billing_city))</label>
                                            <input id="billing-city" name="billing_city" required="" autocomplete="billing address-level2" value=(&draft.billing_city)>
                                        </span>
                                        <span>
                                            <label for="billing-postal-code">(t!(checkout_billing_postal_code))</label>
                                            <input id="billing-postal-code" name="billing_postal_code" required="" autocomplete="billing postal-code" value=(&draft.billing_postal_code)>
                                        </span>
                                        <span>
                                            <label for="billing-country">(t!(checkout_billing_country))</label>
                                            <select id="billing-country" name="billing_country" required="" autocomplete="billing country">
                                                for (code, name) in &billing_countries {
                                                    <option value=(*code) selected=(*code == billing_country)>(name.as_ref())</option>
                                                }
                                            </select>
                                        </span>
                                    </div>
                                    if shopper.is_some() {
                                        <label class="check">
                                            <input type="checkbox" name="save_billing_address" value="1">
                                            " " (t!(checkout_billing_save))
                                        </label>
                                    }
                                </fieldset>
                                <p class="hint" data-import-notice="">(t!(checkout_import_notice))</p>
                                if shopper.is_some() {
                                    <label class="check">
                                        <input type="checkbox" name="save_address" value="1" checked="">
                                        " " (t!(checkout_address_save))
                                    </label>
                                }
                                <label for="checkout-note">(t!(checkout_note))</label>
                                <textarea id="checkout-note" name="note" rows="2">(&draft.note)</textarea>
                                <label class="check">
                                    <input type="checkbox" name="newsletter" value="1" data-checkout-newsletter="">
                                    " " (t!(checkout_newsletter))
                                </label>
                            </section>
                            // Taken whole by the page's script when the country
                            // picked prices the offers otherwise.
                            <div data-offers-slot="">
                            if !offers.is_empty() {
                                <section class="card offers" aria-labelledby="checkout-offers-title" data-checkout-offers="">
                                    <h2 id="checkout-offers-title">(t!(checkout_offers_title))</h2>
                                    <ul>
                                        for offer in &offers {
                                            <li data-checkout-offer=(&offer.name)>
                                                if let Some(url) = &offer.image_url {
                                                    <img src=(url) alt="" width="56" height="56" loading="lazy">
                                                } else {
                                                    <span></span>
                                                }
                                                <span class="what">
                                                    <strong>(offer.heading())</strong>
                                                    if offer.title.is_some() { <small>(&offer.name)</small> }
                                                    if let Some(label) = &offer.variant_label { <small class="variant">(label)</small> }
                                                    <span>
                                                        <s aria-label=(t!(checkout_offer_instead_of, price: offer.price()))>(offer.price())</s> " "
                                                        <strong class="price" data-offer-price="">(offer.offer_price())</strong> " "
                                                        <span class="off">"−" (offer.percent_off()) "%"</span>
                                                    </span>
                                                </span>
                                                // The offer's own form sits after this one: forms do not nest.
                                                <button type="submit" form=(format!("offer-{}", offer.offer_id))
                                                    aria-label=(t!(checkout_offer_add_label, name: &offer.name, price: offer.offer_price()))>(t!(checkout_offer_add))</button>
                                            </li>
                                        }
                                    </ul>
                                </section>
                            }
                            </div>
                            <section class="card">
                                <h2>(t!(checkout_payment_title))</h2>
                                <p class="hint">(t!(checkout_payment_secure))</p>
                                if setup.is_some() {
                                    <div id="payment-element"></div>
                                } else {
                                    <p class="hint" data-payments-off="">(t!(checkout_payments_off))</p>
                                }
                                <p class="notice" role="alert" data-payment-error="" hidden=""></p>
                                <button class="primary place">(t!(checkout_pay_button)) " · " <span data-place-total="">(&total)</span></button>
                            </section>
                        </form>
                        <div data-offer-forms="">
                        for offer in &offers {
                            <form id=(format!("offer-{}", offer.offer_id)) method="post" action=(href!(crate::app::cart::add::add))>
                                <input type="hidden" name="slug" value=(offer.slug.as_deref().unwrap_or_default())>
                                <input type="hidden" name="variant_id" value=(offer.variant_id.as_deref().unwrap_or_default())>
                                <input type="hidden" name="quantity" value="1">
                                <input type="hidden" name="offer" value=(&offer.offer_id)>
                                <input type="hidden" name="back" value="checkout">
                            </form>
                        }
                        </div>
                    </div>
                </div>
                if setup.is_some() {
                    <script src="https://js.stripe.com/v3/"></script>
                }
                <script>(Unescaped::new_unchecked(CHECKOUT_SCRIPT))</script>
            </div>
        )
    })
}

/// The page a refusal sends the shopper back to.
pub(crate) fn back(cx: &Cx, asked: &Asked) -> String {
    match asked {
        Asked::Refused {
            code,
            to_cart: true,
        } => cart_url(cx, *code),
        Asked::Refused { code, .. } => checkout_url(cx, *code),
        Asked::Open(_) => checkout_url(cx, None),
    }
}

/// The form sent without the page's script: Stripe's form needs it, so a
/// payment cannot be confirmed this way; a refusal is still worded.
#[route(POST)]
pub async fn place(cx: &Cx, Form(form): Form<CheckoutForm>) -> Result<SeeOther> {
    let asked = ask_to_pay(cx, form).await?;
    Ok(see_other(back(cx, &asked)))
}
