//! Group data: settings (companies, company-pair clearing accounts, inter-company billing and
//! stock settings), the link every inter-company document carries, the group's requests and
//! its rejections (the group design spec).

use crate::model::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- link on documents

/// What an inter-company transaction is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GroupKind {
    /// Cross-company posting with automatic clearing lines (GL-052).
    CrossCompany,
    /// One company pays or receives for another (GL-053, APAR-098).
    Payment,
    /// Inter-company invoice: seller's receivable and revenue, buyer's payable and cost (SAL-110/111).
    Billing,
    /// Inter-company credit memo (SAL-112).
    CreditMemo,
    /// Stock moved between companies at cost (MAT-052).
    StockTransfer,
    /// Inter-company stock transport: issue and billing; goods in transit at the buyer (MAT-061, SAL-114).
    StockTransport,
    /// Receipt of goods in transit at the receiving company (follow-on of a stock transport).
    TransitReceipt,
    /// Asset moved between companies (AST-065/066).
    AssetTransfer,
    /// Reversal of every document of a transaction (GL-054, APAR-099).
    Reversal,
    /// Field change applied to every document of a transaction (GL-055).
    Change,
}

/// Goods of a stock transport (for the open quantity in transit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goods {
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
}

/// Link of a document to its inter-company transaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupLink {
    /// Group transaction number (`IC` + 10 digits).
    pub transaction: String,
    pub kind: GroupKind,
    /// This document is part `part` (1-based, in posting order) of `parts`.
    pub part: u32,
    pub parts: u32,
    /// Companies of the transaction, in order of their first document.
    pub companies: Vec<String>,
    /// The transaction this one reverses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverses: Option<String>,
    /// The transaction this one follows (receipt of goods in transit, field change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refers: Option<String>,
    /// Goods of a stock transport (on its documents) or of a receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goods: Option<Goods>,
}

// ---------------------------------------------------------------- settings

/// A company of the group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanySettings {
    /// Trading partner id of the company on other companies' lines (default the company).
    #[serde(default)]
    pub trading_partner: Option<String>,
}

/// Clearing accounts of a company toward one partner company (reference standard: per
/// company pair, one account for receivables and one for payables; G/L accounts, or
/// customer/vendor reconciliation accounts with the partner id).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairAccounts {
    pub company: String,
    pub partner_company: String,
    /// Debited when the company gets a receivable from the partner company.
    pub receivable: String,
    /// Credited when the company owes the partner company.
    pub payable: String,
    /// Customer id when `receivable` is a customer reconciliation account.
    #[serde(default)]
    pub receivable_partner: Option<String>,
    /// Vendor id when `payable` is a vendor reconciliation account.
    #[serde(default)]
    pub payable_partner: Option<String>,
}

/// Inter-company billing between a selling (supplying) and a buying company.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingSettings {
    pub seller: String,
    pub buyer: String,
    /// Seller: document type of the inter-company invoice and credit memo.
    pub billing_doc_type: String,
    #[serde(default)]
    pub credit_doc_type: Option<String>,
    /// Seller: customer reconciliation account and the buying company as customer.
    pub customer_account: String,
    pub customer: String,
    /// Seller: inter-company revenue account.
    pub revenue: String,
    /// Buyer: document type of the vendor invoice.
    pub invoice_doc_type: String,
    /// Buyer: vendor reconciliation account and the selling company as vendor.
    pub vendor_account: String,
    pub vendor: String,
    /// Buyer: account debited by an inter-company invoice without goods (cost of sales of a
    /// third-party order, services).
    pub cost: String,
    /// Buyer: stock in transit (goods issued by the seller, not yet received).
    #[serde(default)]
    pub transit: Option<String>,
}

/// Movement types used by the group in every company (same code in each).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockSettings {
    /// Issue at stock value against a typed account (cross-company transfer, sender).
    #[serde(default)]
    pub transfer_issue: String,
    /// Receipt with a value against a typed account (transfer receiver, receipt from transit).
    #[serde(default)]
    pub transfer_receipt: String,
    /// Issue for a delivery (offsetting cost of sales).
    #[serde(default)]
    pub delivery_issue: String,
    /// Receipt of returned goods (offsetting cost of sales).
    #[serde(default)]
    pub return_receipt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupConfig {
    pub companies: BTreeMap<String, CompanySettings>,
    #[serde(default)]
    pub clearing: Vec<PairAccounts>,
    /// Document type of cross-company postings and of the paying company's payment document.
    #[serde(default)]
    pub doc_type: String,
    #[serde(default)]
    pub billing: Vec<BillingSettings>,
    #[serde(default)]
    pub stock: StockSettings,
}

impl GroupConfig {
    /// Trading partner id of a company.
    pub fn trading_partner(&self, company: &str) -> String {
        self.companies.get(company).and_then(|c| c.trading_partner.clone()).unwrap_or_else(|| company.to_string())
    }

    /// Company of a trading partner id.
    pub fn company_of(&self, trading_partner: &str) -> Option<String> {
        self.companies.keys().find(|c| self.trading_partner(c) == trading_partner).cloned()
    }

    pub fn pair(&self, company: &str, partner: &str) -> Option<&PairAccounts> {
        self.clearing.iter().find(|p| p.company == company && p.partner_company == partner)
    }

    pub fn billing(&self, seller: &str, buyer: &str) -> Option<&BillingSettings> {
        self.billing.iter().find(|b| b.seller == seller && b.buyer == buyer)
    }
}

// ---------------------------------------------------------------- requests

/// Lines of one company in a cross-company posting (they need not balance).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyLines {
    pub company: String,
    pub lines: Vec<JournalLine>,
}

/// Cross-company posting (GL-052): one entry, one balanced document per company. The first
/// part is the leading company: it gets one clearing line per other company; each other
/// company gets one clearing line back to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossCompany {
    pub date: Date,
    pub currency: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
    /// Default the group's document type.
    #[serde(default)]
    pub doc_type: Option<String>,
    pub parts: Vec<CompanyLines>,
}

/// Items of one company paid (or received) by another company.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerItems {
    pub company: String,
    /// Customer/vendor reconciliation account and partner of the items.
    pub account: String,
    pub partner: Option<String>,
    pub items: Vec<ItemRef>,
    /// Amount (positive) of the payment that settles these items.
    pub amount: Decimal,
    #[serde(default)]
    pub mode: ClearingMode,
    pub doc_type: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Cross-company payment (GL-053, APAR-098): the paying company's bank moves the money; each
/// owner company clears its items against its clearing account toward the paying company.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrossPayment {
    pub date: Date,
    pub currency: String,
    pub paying_company: String,
    pub bank_account: String,
    /// Default the group's document type.
    #[serde(default)]
    pub doc_type: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
    pub owners: Vec<OwnerItems>,
}

/// One item of an inter-company invoice.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcItem {
    /// Material and supplying plant (goods issue / return receipt in the seller).
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub quantity: Decimal,
    /// Transfer price (document currency, positive).
    pub amount: Decimal,
    /// Buyer's debit account instead of the billing settings' cost account.
    #[serde(default)]
    pub cost_account: Option<String>,
}

/// Inter-company invoice or credit memo (SAL-109 - SAL-112).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcBilling {
    pub date: Date,
    pub seller: String,
    pub buyer: String,
    pub currency: String,
    pub items: Vec<IcItem>,
    /// Seller posts the goods issue of the delivery (items with material and plant).
    #[serde(default)]
    pub goods_issue: bool,
    /// Credit memo instead of an invoice.
    #[serde(default)]
    pub credit_memo: bool,
    /// Credit memo for returned goods: the seller receives them back into stock.
    #[serde(default)]
    pub return_goods: bool,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// Stock moved between plants of two companies at the issuing plant's value (MAT-052).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockTransfer {
    pub date: Date,
    pub from_company: String,
    pub from_plant: String,
    pub to_company: String,
    pub to_plant: String,
    pub material: String,
    pub quantity: Decimal,
}

/// Inter-company stock transport (MAT-061, SAL-114): goods issue and billing by the issuing
/// company; payable and stock in transit at the receiving company until the receipt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockTransport {
    pub date: Date,
    pub seller: String,
    pub buyer: String,
    pub from_plant: String,
    pub to_plant: String,
    pub material: String,
    pub quantity: Decimal,
    pub currency: String,
    /// Transfer price of the whole quantity.
    pub amount: Decimal,
    #[serde(default)]
    pub reference: Option<String>,
}

/// Receipt of goods in transit (all of the open quantity, or part of it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransitReceipt {
    pub date: Date,
    pub transaction: String,
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// How an asset moves between companies (AST-065/066).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetVariant {
    /// Receiver takes cost and accumulated depreciation (original values kept); settled at
    /// book value; no gain.
    Gross,
    /// Receiver takes the book value as cost; no gain.
    Net,
    /// Sale at a price: sender books gain or loss, receiver takes the price as cost.
    Price(Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetAccounts {
    pub cost: String,
    pub accumulated: String,
}

/// Inter-company asset transfer (ledger side; amounts in the document currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetTransfer {
    pub date: Date,
    pub sender: String,
    pub receiver: String,
    pub currency: String,
    /// Asset id (text and assignment of the lines).
    pub asset: String,
    pub cost: Decimal,
    pub accumulated: Decimal,
    pub variant: AssetVariant,
    pub sender_accounts: AssetAccounts,
    pub receiver_accounts: AssetAccounts,
    /// Sender's gain and loss accounts (price variant).
    #[serde(default)]
    pub gain: Option<String>,
    #[serde(default)]
    pub loss: Option<String>,
    /// Default the group's document type.
    #[serde(default)]
    pub doc_type: Option<String>,
}

// ---------------------------------------------------------------- rejections

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupRejection {
    UnknownCompany(String),
    SameCompany(String),
    NoPairAccounts {
        company: String,
        partner: String,
    },
    /// The pair account must be a G/L account here (payment bank side, stock movements).
    PairAccountNotGl(String),
    NoBillingSettings {
        seller: String,
        buyer: String,
    },
    NoMovementType(&'static str),
    UnknownTransaction(String),
    AlreadyReversed(String),
    /// A later step (receipt of goods in transit) must be reversed first.
    FollowOnExists(String),
    NothingToReceive(String),
    Invalid(&'static str),
    /// A company refused its part; nothing was posted anywhere.
    Part {
        company: String,
        rejection: Rejection,
    },
}

impl std::fmt::Display for GroupRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for GroupRejection {}
