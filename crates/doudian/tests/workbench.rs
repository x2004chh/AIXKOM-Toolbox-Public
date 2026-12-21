use aixkom_doudian::{Ctx, Page, Workbench, handle};
use serde_json::Value;
struct Window {
    next_shop: &'static str,
}
impl Window {
    fn page(&self, next: bool) -> Page {
        Page {
            shop: if next { self.next_shop } else { "fixture-shop" }.into(),
            url: "https://fxg.jinritemai.com/ffa/g/list?page=1".into(),
            total_names: vec!["共 2 件商品".into()],
            cell_names: vec![
                if next {
                    "乙 ID：100002 款号：A 025 复制款号"
                } else {
                    "甲 ID：100001 货号：0012 复制货号"
                }
                .into(),
            ],
            previous: next,
            next: !next,
        }
    }
}
impl Workbench for Window {
    fn expected_shop(&self) -> Result<String, String> {
        Ok("fixture-shop".into())
    }
    fn first(&self) -> Result<Page, String> {
        Ok(self.page(false))
    }
    fn next(&self) -> Result<Page, String> {
        Ok(self.page(true))
    }
}
fn run(next_shop: &'static str) -> Value {
    serde_json::to_value(handle(
        "read_doudian_workbench",
        &[],
        &Ctx::new(Box::new(Window { next_shop })),
    ))
    .unwrap()
}
#[test]
fn full_catalog_and_cross_shop() {
    let ok = run("fixture-shop");
    assert_eq!(ok["data"]["items"][1]["product_code"], "A 025");
    assert_eq!(ok["data"]["items"][0]["product_code"], "0012");
    assert_eq!(run("other")["ok"], false);
}
