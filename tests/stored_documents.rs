//! Issue 85: documents stored before a field was added to a type kept on the document must
//! still replay. The fixtures below are frozen JSON in the layout of a build before the late
//! fields (order line components and supplying plant, delivery-cost tax code, notification
//! order) existed, each with the hash that build stored. Replay parses the stored JSON and
//! recomputes the hash from the re-serialised document, so a field that reads back as empty
//! must not be written back.

use ledger_kernel::Document;

const ORDER: &str = r#"{"number":"PO-85","doc_type":"PO","legal_numbering":false,"company":"1000","fiscal_year":2026,"period":8,"date":{"y":2026,"m":11,"d":2},"currency":"INR","text":"Order PO-85","reverses":null,"lines":[],"stock":[],"grir":[],"hash":"4c1c4ba34771944a09d86c1e390784e3b1fd4a8c7f891475e6723ccb0b38c7ba","logistics":{"order":{"po":"PO-85","date":{"y":2026,"m":11,"d":2},"vendor":"V-1","vendor_account":"220900","currency":"INR","fixed_rate":null,"terms":null,"validity":null,"lines":[{"item":10,"category":"Standard","material":"M-100","plant":"P1","storage_location":null,"stock_type":"Unrestricted","quantity":"10","unit":null,"price":"1000","price_unit":null,"price_uom":null,"account_assignment":null,"goods_receipt":true,"gr_non_valuated":false,"gr_based":false,"free_of_charge":false,"returns_item":false,"over_tolerance_pct":null,"under_tolerance_pct":null,"unlimited_over":false,"delivery_completed":false,"delivery_date":null,"estimated_price":false,"conditions":[{"condition":"FRT","basis":"Fixed","rate":"500","vendor":null,"currency":null}],"limit":null,"tax_code":null}]}}}"#;

const NOTIFICATION: &str = r#"{"number":"QN-85","doc_type":"QN","legal_numbering":false,"company":"1000","fiscal_year":2026,"period":8,"date":{"y":2026,"m":11,"d":4},"currency":"INR","text":"Notification QN-85","reverses":null,"lines":[],"stock":[],"grir":[],"hash":"0f26d6aa4f24e6f9a36f9d667c726ada70aa5a67f43ab90eaee6f785d96b7d5d","quality":{"events":[{"Notification":{"id":"QN-85","date":{"y":2026,"m":11,"d":4},"kind":"Vendor","vendor":"V-1","lot":null,"defect_quantity":"2","text":"Cracked housing"}}]}}"#;

fn replays(name: &str, stored: &str) {
    let doc: Document = serde_json::from_str(stored).unwrap_or_else(|e| panic!("{name}: {e}"));
    let again = serde_json::to_string(&doc).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(again, stored, "{name}: the stored document re-serialises differently");
    assert!(doc.verify(), "{name}: the stored hash no longer matches");
}

#[test]
fn issue_85_purchase_order_stored_before_late_fields_replays() {
    replays("order", ORDER);
}

#[test]
fn issue_85_quality_notification_stored_before_late_fields_replays() {
    replays("notification", NOTIFICATION);
}
