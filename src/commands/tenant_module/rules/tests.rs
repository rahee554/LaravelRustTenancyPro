use super::*;
use crate::modules::ModuleSpec;

fn catalog() -> ModuleCatalog {
    let spec = |key: &str| ModuleSpec::new(key).expect("a key");
    ModuleCatalog::new([
        spec("stock"),
        spec("sales").requires("stock").expect("a key"),
    ])
    .expect("a catalog")
}

const WORDS: [Start; 3] = [Start::Always, Start::Default, Start::OnRequest];

/// Every old pair of rules with every new one, named or left out.
#[test]
fn a_named_module_gets_its_rule_and_the_others_keep_theirs() {
    let catalog = catalog();
    let choices = || WORDS.into_iter().map(Some).chain([None]);
    for (stock, sales) in WORDS
        .iter()
        .flat_map(|a| WORDS.iter().map(move |b| (*a, *b)))
    {
        let old = Rules::new([("stock".to_owned(), stock), ("sales".to_owned(), sales)]);
        for (to_stock, to_sales) in choices().flat_map(|a| choices().map(move |b| (a, b))) {
            let mut words = Vec::new();
            for (module, to) in [("stock", to_stock), ("sales", to_sales)] {
                words.extend(to.map(|rule| format!("{module}={}", rule.as_str())));
            }
            let new = read(&catalog, &old, &words).expect("rules");
            let (stock_now, sales_now) = (to_stock.unwrap_or(stock), to_sales.unwrap_or(sales));
            assert_eq!(new.start("stock"), stock_now);
            assert_eq!(new.start("sales"), sales_now);
            let moved = usize::from(stock_now != stock) + usize::from(sales_now != sales);
            assert_eq!(changes(&catalog, &old, &new).len(), moved);
        }
    }
}

#[test]
fn what_is_no_rule_is_refused_and_not_repeated() {
    let old = Rules::default();
    for words in [
        &["stock"][..],
        &["core=request"],
        &["nope=always"],
        &["<b>=always"],
        &["=always"],
        &["stock=never"],
        &["stock=ALWAYS"],
        &["stock="],
        &["stock=always=always"],
        &["stock=always", "stock=default"],
    ] {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        let why = read(&catalog(), &old, &words).expect_err("refused");
        assert!(!why.contains("nope") && !why.contains("<b>"), "{why}");
    }
}
