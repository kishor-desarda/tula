//! Walks through a purchase-to-stock-to-invoice flow and prints every document.

use ledger_kernel::sample::{self, invoice, issue, journal, receipt, reverse};
use ledger_kernel::*;

fn show(label: &str, r: Result<Document, Rejection>) -> Option<String> {
    println!("\n### {label}");
    match r {
        Err(e) => {
            println!("    REJECTED: {e}");
            None
        }
        Ok(d) => {
            println!(
                "    {} | type {} | {} | FY{} P{:02} | doc currency {}{}",
                d.number,
                d.doc_type,
                d.date,
                d.fiscal_year,
                d.period,
                d.currency,
                if d.legal_numbering { " | legal series" } else { "" }
            );
            println!("    {:<3} {:<19} {:<7} {:>12} {:>12} {:>10}", "#", "role", "account", d.currency, "INR", "USD");
            for l in &d.lines {
                println!("    {:<3} {:<19} {:<7} {:>12} {:>12} {:>10}", l.no, format!("{:?}", l.role), l.account, l.doc, l.local, l.group);
            }
            let blocks: Vec<_> = d.lines.iter().flat_map(|l| l.payment_block.clone()).collect();
            if !blocks.is_empty() {
                println!("    PAYMENT BLOCKED: {blocks:?}");
            }
            println!("    hash {}…", d.hash.get(..16).unwrap_or(""));
            Some(d.number)
        }
    }
}

fn main() {
    let mut k = Kernel::new(sample::config());
    let dec = |m, d| Date::new(2026, m, d);

    show("Goods receipt PO1: 10 x M-100 @ 5.00 USD (rate 84)", k.execute(&receipt(dec(12, 5), "PO1", "M-100", "P1", "10", "5", "USD")));
    show("Goods receipt PO2: 10 x M-100 @ 6.00 USD (rate 85)", k.execute(&receipt(dec(12, 11), "PO2", "M-100", "P1", "10", "6", "USD")));
    let gi = show("Goods issue 5 x M-100 at moving average", k.execute(&issue(dec(12, 12), "M-100", "P1", "5")));
    show("Vendor invoice PO1: 10 for 52.00 USD (rate 85)", k.execute(&invoice(dec(12, 13), "PO1", "10", "52.00")));
    show("Vendor invoice PO2: 12 for 72.00 USD (only 10 received)", k.execute(&invoice(dec(12, 13), "PO2", "12", "72.00")));
    show("Goods receipt PO2: the 2 missing pieces @ 6.50 USD", k.execute(&receipt(dec(12, 13), "PO2", "M-100", "P1", "2", "6.50", "USD")));
    show("Goods issue 18 (only 17 in stock)", k.execute(&issue(dec(12, 13), "M-100", "P1", "18")));
    show("Goods receipt in January (stock period closed)", k.execute(&receipt(Date::new(2027, 1, 5), "PO3", "M-100", "P1", "1", "1", "USD")));
    show("Manual journal to the stock account", k.execute(&journal("JE", dec(12, 13), "INR", &[("441400", None, "100"), ("111400", None, "-100")])));
    show(
        "Journal in EUR that needs a rounding line",
        k.execute(&journal("JE", dec(12, 13), "EUR", &[("600500", None, "0.05"), ("600500", None, "0.05"), ("111400", None, "-0.10")])),
    );
    let sale = [("180300", Some("C-1"), "1180.00"), ("860500", None, "-1180.00")];
    let inv = show("Sales invoice (legal GST series)", k.execute(&journal("SI", dec(12, 13), "INR", &sale)));
    show("Unbalanced sales invoice", k.execute(&journal("SI", dec(12, 13), "INR", &[("180300", Some("C-1"), "1"), ("860500", None, "-2")])));
    show("Next sales invoice (no gap)", k.execute(&journal("SI", dec(12, 13), "INR", &sale)));
    if let Some(n) = inv {
        show("Reverse first sales invoice -> credit note series", k.execute(&reverse(dec(12, 13), &n)));
    }
    if let Some(n) = gi {
        show("Reverse the goods issue", k.execute(&reverse(dec(12, 13), &n)));
        show("Reverse it again", k.execute(&reverse(dec(12, 13), &n)));
    }

    println!("\n### Balances (INR / USD)");
    for (acc, b) in &k.state.balances {
        let name = k.config.accounts.get(acc).map(|a| a.name.as_str()).unwrap_or("");
        println!("    {acc} {name:<34} {:>12} {:>10}", b.local, b.group);
    }
    for ((m, p), s) in &k.state.stock {
        println!("    stock {m}/{p}: {} pcs, {} INR, {} USD", s.quantity, s.local, s.group);
    }
    match check::audit(&k.config, &k.state) {
        Ok(()) => println!("\naudit: all invariants hold"),
        Err(e) => println!("\naudit FAILED: {e}"),
    }
}
