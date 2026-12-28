#![forbid(unsafe_code)]

use crisp_vision::{OcrSpan, extract_table};

fn line(text: &str) -> OcrSpan {
    OcrSpan {
        text: text.into(),
        x: 0.1,
        y: 0.3,
        w: 0.8,
        h: 0.05,
        confidence: 0.95,
    }
}

fn cell(text: &str, x: f64, y: f64) -> OcrSpan {
    OcrSpan {
        x,
        y,
        w: 0.12,
        h: 0.04,
        ..line(text)
    }
}

#[test]
fn grid_alignment_handles_jitter_empty_cells_and_markdown_escaping() {
    let spans = [
        cell("北京", 0.11, 0.31),
        cell("城市", 0.10, 0.11),
        cell("Price | USD", 0.72, 0.10),
        cell("数量", 0.40, 0.115),
        cell("15", 0.71, 0.305),
        cell("上海", 0.095, 0.505),
        cell("4", 0.405, 0.5),
        cell("30", 0.725, 0.50),
    ];
    let table = extract_table(&spans).unwrap();
    assert_eq!(
        table.to_markdown(),
        "| 城市 | 数量 | Price \\| USD |\n| --- | --- | --- |\n| 北京 |  | 15 |\n| 上海 | 4 | 30 |"
    );
    assert_eq!(
        table.to_tsv(),
        "城市\t数量\tPrice | USD\n北京\t\t15\n上海\t4\t30"
    );
}

#[test]
fn prose_and_unrelated_columns_are_not_tables() {
    let column = [
        cell("First sentence", 0.1, 0.1),
        cell("Second sentence", 0.1, 0.2),
    ];
    assert!(extract_table(&column).is_none());
    let row = [cell("First", 0.1, 0.1), cell("Second", 0.6, 0.1)];
    assert!(extract_table(&row).is_none());
    let prose = [
        cell("These", 0.1, 0.1),
        cell("are words.", 0.3, 0.1),
        cell("More on", 0.1, 0.2),
        cell("another line.", 0.54, 0.2),
    ];
    assert!(extract_table(&prose).is_none());
    let words = [
        cell("They", 0.1, 0.1),
        cell("left.", 0.225, 0.1),
        cell("They", 0.1, 0.2),
        cell("came.", 0.225, 0.2),
    ];
    assert!(extract_table(&words).is_none());
    let grid = [
        cell("A", 0.1, 0.1),
        cell("B", 0.6, 0.1),
        cell("1", 0.1, 0.2),
        cell("2", 0.6, 0.2),
    ];
    assert_eq!(extract_table(&grid).unwrap().to_tsv(), "A\tB\n1\t2");
}
