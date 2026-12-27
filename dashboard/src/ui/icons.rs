//! The icons the pages draw, from the Lucide set `build.rs` stages (ISC
//! licence). One constant per use keeps the names in one place; an unknown
//! name fails the build with the Lucide name in the error.

use topcoat::icon::{IconData, iconify::iconify_icon};

// Navigation.
pub const DASHBOARD: IconData = iconify_icon!("lucide:layout-dashboard");
pub const COMPANIES: IconData = iconify_icon!("lucide:building-2");
pub const RESEARCH: IconData = iconify_icon!("lucide:telescope");
pub const ACCOUNT: IconData = iconify_icon!("lucide:user-round");
pub const TENANTS: IconData = iconify_icon!("lucide:store");
pub const USERS: IconData = iconify_icon!("lucide:users");
pub const PRODUCTS: IconData = iconify_icon!("lucide:package");
pub const CATEGORIES: IconData = iconify_icon!("lucide:folder-tree");
pub const FEED: IconData = iconify_icon!("lucide:rss");
pub const COSTS: IconData = iconify_icon!("lucide:calculator");
pub const PROPOSALS: IconData = iconify_icon!("lucide:clipboard-check");
pub const WRITER: IconData = iconify_icon!("lucide:pen-line");
pub const ORDERS: IconData = iconify_icon!("lucide:shopping-bag");
pub const CARTS: IconData = iconify_icon!("lucide:shopping-cart");
pub const CUSTOMERS: IconData = iconify_icon!("lucide:contact");
pub const INVOICES: IconData = iconify_icon!("lucide:file-text");
pub const SALES: IconData = iconify_icon!("lucide:chart-column");
pub const ADS: IconData = iconify_icon!("lucide:mouse-pointer-click");
pub const LAUNCH: IconData = iconify_icon!("lucide:rocket");
pub const CHECKPOINTS: IconData = iconify_icon!("lucide:milestone");
pub const DISCOUNTS: IconData = iconify_icon!("lucide:ticket-percent");
pub const OFFERS: IconData = iconify_icon!("lucide:tag");
pub const REVIEWS: IconData = iconify_icon!("lucide:star");
pub const MESSAGES: IconData = iconify_icon!("lucide:message-square");
pub const NEWSLETTER: IconData = iconify_icon!("lucide:newspaper");
pub const AUTOMATIONS: IconData = iconify_icon!("lucide:workflow");
pub const PAGES: IconData = iconify_icon!("lucide:book-open");
pub const ARTICLES: IconData = iconify_icon!("lucide:newspaper");
pub const ANNOUNCEMENTS: IconData = iconify_icon!("lucide:megaphone");
pub const NEWSLETTER_POPUP: IconData = iconify_icon!("lucide:mail-plus");
pub const CRAWLERS: IconData = iconify_icon!("lucide:bot");
pub const LANGUAGES: IconData = iconify_icon!("lucide:languages");
pub const REDIRECTS: IconData = iconify_icon!("lucide:corner-up-right");
pub const GOOGLE_TAG: IconData = iconify_icon!("lucide:chart-no-axes-column");
pub const META_PIXEL: IconData = iconify_icon!("lucide:scan-eye");
pub const SEARCH_CONSOLE: IconData = iconify_icon!("lucide:text-search");
pub const MERCHANT_CENTER: IconData = iconify_icon!("lucide:badge-check");
pub const GOOGLE: IconData = iconify_icon!("lucide:link");
pub const PAYMENTS: IconData = iconify_icon!("lucide:credit-card");
pub const ALIEXPRESS: IconData = iconify_icon!("lucide:package-plus");
pub const SHIPPING: IconData = iconify_icon!("lucide:truck");
pub const MARKETS: IconData = iconify_icon!("lucide:globe");
pub const MAIL: IconData = iconify_icon!("lucide:mail");
pub const INVOICING: IconData = iconify_icon!("lucide:receipt");
pub const MEMBERS: IconData = iconify_icon!("lucide:users-round");
pub const ROLES: IconData = iconify_icon!("lucide:shield");
pub const API_KEYS: IconData = iconify_icon!("lucide:key-round");
pub const INVITATIONS: IconData = iconify_icon!("lucide:mail-open");

// Chrome.
pub const SUN: IconData = iconify_icon!("lucide:sun");
pub const MOON: IconData = iconify_icon!("lucide:moon");
pub const MONITOR: IconData = iconify_icon!("lucide:monitor");
pub const LOG_OUT: IconData = iconify_icon!("lucide:log-out");
pub const LOG_IN: IconData = iconify_icon!("lucide:log-in");
pub const CLOSE: IconData = iconify_icon!("lucide:x");
pub const SEARCH: IconData = iconify_icon!("lucide:search");
pub const CHEVRON_LEFT: IconData = iconify_icon!("lucide:chevron-left");
pub const PLUS: IconData = iconify_icon!("lucide:plus");

// Notices and states.
pub const CHECK: IconData = iconify_icon!("lucide:circle-check");
pub const WARNING: IconData = iconify_icon!("lucide:triangle-alert");
pub const INFO: IconData = iconify_icon!("lucide:info");
pub const ERROR: IconData = iconify_icon!("lucide:circle-x");
pub const CLOCK: IconData = iconify_icon!("lucide:clock");

// Automation blocks.
pub const TRIGGER: IconData = iconify_icon!("lucide:zap");
pub const WAIT: IconData = iconify_icon!("lucide:timer");
pub const CONDITION: IconData = iconify_icon!("lucide:split");
pub const NOTIFY: IconData = iconify_icon!("lucide:bell-ring");
pub const WEBHOOK: IconData = iconify_icon!("lucide:webhook");
pub const DISCORD: IconData = iconify_icon!("lucide:messages-square");
pub const BLOCK: IconData = iconify_icon!("lucide:box");
pub const GRIP: IconData = iconify_icon!("lucide:grip-vertical");
pub const ARROW_UP: IconData = iconify_icon!("lucide:arrow-up");
pub const ARROW_DOWN: IconData = iconify_icon!("lucide:arrow-down");
pub const MOVE: IconData = iconify_icon!("lucide:move");
pub const TRASH: IconData = iconify_icon!("lucide:trash-2");
