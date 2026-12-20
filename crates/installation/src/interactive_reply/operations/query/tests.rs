use super::*;

fn query(input: Value) -> Query {
    serde_json::from_value(input).unwrap()
}

fn table(name: &str, body: &str) -> Result<Vec<Value>> {
    let (kind, media_type) = crate::artifacts::file::classify(name, body.as_bytes());
    let file = json!({ "name": name, "kind": kind, "mediaType": media_type });
    records(&file, body.as_bytes()).map(|(rows, _)| rows)
}

fn numbers(count: usize) -> Vec<Value> {
    (0..count)
        .map(|n| json!({ "n": n, "tag": if n % 2 == 0 { "even" } else { "odd" } }))
        .collect()
}

fn column<'a>(page: &'a Value, key: &str) -> Vec<&'a Value> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row[key])
        .collect()
}

#[test]
fn cursors_are_bound_to_the_rows_the_query_and_the_audience() {
    let mut input = json!({ "kind": "artifact", "id": "self", "limit": 2 });
    let first = page(&query(input.clone()), "owner", numbers(5), None).unwrap();
    assert_eq!(column(&first, "n"), [0, 1]);
    assert_eq!(first["partial"], true);

    input["cursor"] = first["nextCursor"].clone();
    let second = page(&query(input.clone()), "owner", numbers(5), None).unwrap();
    assert_eq!(column(&second, "n"), [2, 3]);
    assert_eq!(second["revision"], first["revision"]);

    // The source changed between pages.
    let mut changed = numbers(5);
    changed[4]["tag"] = "edited".into();
    let error = page(&query(input.clone()), "owner", changed, None).unwrap_err();
    assert_eq!(error.status, 409);
    assert!(error.message.contains("Restart at the first page"));

    // Another principal, another query or a fabricated cursor.
    let error = page(&query(input.clone()), "member", numbers(5), None).unwrap_err();
    assert_eq!(error.status, 409);
    let mut other = input.clone();
    other["filter"] = "even".into();
    assert_eq!(
        page(&query(other), "owner", numbers(5), None)
            .unwrap_err()
            .status,
        409
    );
    input["cursor"] = "forged.2".into();
    assert_eq!(
        page(&query(input.clone()), "owner", numbers(5), None)
            .unwrap_err()
            .status,
        409
    );
    input["cursor"] = format!("{}.9", text(&first, "revision")).into();
    assert_eq!(
        page(&query(input), "owner", numbers(5), None)
            .unwrap_err()
            .status,
        400
    );
}

#[test]
fn predicates_compare_like_types_only() {
    let rows = vec![
        json!({ "name": "a", "score": 5 }),
        json!({ "name": "b", "score": "5" }),
        json!({ "name": "c", "score": null }),
        json!({ "name": "d", "score": 10 }),
        json!({ "name": "e", "score": true }),
        json!({ "name": "f", "score": 5.0 }),
    ];
    let select = |test: &str, value: Value| {
        let q = query(json!({
            "kind": "artifact", "id": "self",
            "predicate": { "column": "score", "test": test, "value": value },
        }));
        q.validate().unwrap();
        let result = page(&q, "owner", rows.clone(), None).unwrap();
        column(&result, "name")
            .into_iter()
            .map(|name| name.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(select("eq", json!(5)), ["a", "f"]);
    assert_eq!(select("eq", json!(5.0)), ["a", "f"]);
    assert_eq!(select("eq", json!("5")), ["b"]);
    assert_eq!(select("eq", Value::Null), ["c"]);
    assert_eq!(select("gt", json!(4)), ["a", "d", "f"]);
    assert_eq!(select("lt", json!(6)), ["a", "f"]);
    assert_eq!(select("lt", json!("6")), ["b"]);
    assert!(select("gt", json!(false)).contains(&"e".to_owned()));
    assert!(select("gt", Value::Null).is_empty());
    assert!(select("lt", json!(true)).is_empty());

    for predicate in [
        json!({ "column": "score", "test": "ne", "value": 1 }),
        json!({ "column": "score", "test": "eq", "value": [1] }),
        json!({ "column": "score", "test": "eq", "value": { "n": 1 } }),
        json!({ "column": "score", "test": "gt", "value": 1e300 }),
    ] {
        let q = query(json!({ "kind": "artifact", "id": "self", "predicate": predicate }));
        assert_eq!(q.validate().unwrap_err().status, 400, "{predicate}");
    }
    let unknown = query(json!({
        "kind": "artifact", "id": "self",
        "predicate": { "column": "missing", "test": "eq", "value": 1 },
    }));
    assert_eq!(page(&unknown, "owner", rows, None).unwrap_err().status, 400);
}

#[test]
fn sampling_limits_and_stats_describe_the_filtered_rows() {
    let filtered = query(json!({
        "kind": "artifact", "id": "self", "filter": "ODD", "aggregate": "n", "sample": 3,
    }));
    let result = page(&filtered, "owner", numbers(10), None).unwrap();
    assert_eq!(result["total"], 5);
    assert_eq!(column(&result, "n"), [1, 3, 7]);
    assert_eq!(
        result["stats"],
        json!({ "count": 5, "sum": 25.0, "min": 1.0, "max": 9.0, "mean": 5.0 })
    );
    assert_eq!(result["partial"], true);
    assert!(result["nextCursor"].is_null());

    let sorted = query(json!({
        "kind": "artifact", "id": "self", "sort": "n", "descending": true,
        "fields": ["n"], "limit": 3,
    }));
    let result = page(&sorted, "owner", numbers(10), Some(2)).unwrap();
    assert_eq!(column(&result, "n"), [9, 8, 7]);
    assert_eq!(result["columns"], json!(["n"]));
    assert_eq!(result["rows"][0], json!({ "n": 9 }));
    assert_eq!(result["nextPage"], 2);

    let mut sparse = numbers(2);
    for row in &mut sparse {
        row["n"] = Value::Null;
    }
    let empty = query(json!({ "kind": "artifact", "id": "self", "aggregate": "n" }));
    let result = page(&empty, "owner", sparse, None).unwrap();
    assert_eq!(result["stats"]["count"], 0);
    assert!(result["stats"]["mean"].is_null());

    let text_stats = query(json!({ "kind": "artifact", "id": "self", "aggregate": "tag" }));
    let error = page(&text_stats, "owner", numbers(3), None).unwrap_err();
    assert_eq!(error.status, 400);
    let unknown = query(json!({ "kind": "artifact", "id": "self", "sort": "missing" }));
    assert_eq!(
        page(&unknown, "owner", numbers(3), None)
            .unwrap_err()
            .status,
        400
    );

    for bounds in [
        json!({ "limit": 0 }),
        json!({ "limit": 101 }),
        json!({ "sample": 0 }),
        json!({ "sample": 1001 }),
        json!({ "filter": "x".repeat(201) }),
    ] {
        let mut input = json!({ "kind": "artifact", "id": "self" });
        input
            .as_object_mut()
            .unwrap()
            .extend(bounds.as_object().unwrap().clone());
        assert_eq!(query(input).validate().unwrap_err().status, 400, "{bounds}");
    }
}

#[test]
fn the_page_byte_budget_truncates_between_rows_and_refuses_an_oversized_row() {
    let wide = "x".repeat(16_000);
    let rows = (0..20)
        .map(|n| json!({ "n": n, "text": wide }))
        .collect::<Vec<_>>();
    let input = json!({ "kind": "artifact", "id": "self", "limit": 100 });
    let result = page(&query(input), "owner", rows, None).unwrap();
    let returned = result["rows"].as_array().unwrap().len();
    assert!((1..20).contains(&returned));
    assert!(encoded_size(&result["rows"]).unwrap() <= MAX_PAGE);
    assert_eq!(result["partial"], true);
    assert!(text(&result, "nextCursor").ends_with(&format!(".{returned}")));

    let row = (0..11)
        .map(|n| (format!("c{n}"), Value::String(wide.clone())))
        .collect::<Map<_, _>>();
    let rows = vec![Value::Object(row)];
    let all = json!({ "kind": "artifact", "id": "self" });
    let error = page(&query(all), "owner", rows.clone(), None).unwrap_err();
    assert_eq!(error.status, 413);
    let narrow = json!({ "kind": "artifact", "id": "self", "fields": ["c0", "c1"] });
    let result = page(&query(narrow), "owner", rows, None).unwrap();
    assert_eq!(result["rows"].as_array().unwrap().len(), 1);
}

#[test]
fn records_accept_bounded_scalar_tables_only() {
    assert_eq!(
        table("data.csv", "a,b\n1,x\n,2.5\n").unwrap(),
        [json!({ "a": 1, "b": "x" }), json!({ "a": null, "b": 2.5 })]
    );
    assert_eq!(
        table("data.tsv", "a\tb\n1\tx y\n").unwrap(),
        [json!({ "a": 1, "b": "x y" })]
    );
    assert_eq!(
        table("data.json", r#"[{"a":1,"b":"x"}]"#).unwrap(),
        [json!({ "a": 1, "b": "x" })]
    );
    // Integers beyond the exact float range stay text rather than lose digits.
    assert_eq!(
        table("data.csv", "a\n90071992547409930\n").unwrap()[0]["a"],
        "90071992547409930"
    );

    let wide_header = (0..=MAX_COLUMNS)
        .map(|n| format!("c{n}"))
        .collect::<Vec<_>>()
        .join(",");
    let too_many_rows = format!("a\n{}", "1\n".repeat(MAX_ROWS + 1));
    let too_many_cells = format!(
        "{}\n{}",
        (0..10)
            .map(|n| format!("c{n}"))
            .collect::<Vec<_>>()
            .join(","),
        format!("{}\n", ["1"; 10].join(",")).repeat(MAX_CELLS / 10 + 1)
    );
    for (name, body) in [
        ("data.csv", "a,a\n1,2\n".to_owned()),
        ("data.csv", " ,b\n1,2\n".to_owned()),
        ("data.csv", "a,b\n1\n".to_owned()),
        ("data.csv", format!("{wide_header}\n")),
        ("data.csv", too_many_rows),
        ("data.csv", too_many_cells),
        ("data.txt", "a,b\n1,2\n".to_owned()),
        ("data.json", r#"{"a":1}"#.to_owned()),
        ("data.json", "[{\"a\":".to_owned()),
    ] {
        assert_eq!(table(name, &body).unwrap_err().status, 400, "{name}");
    }
    let binary =
        json!({ "name": "data.csv", "kind": "code", "mediaType": "text/plain; charset=utf-8" });
    assert!(records(&binary, b"a\n\xff\xfe\n").is_err());
    let relabelled =
        json!({ "name": "data.csv", "kind": "markdown", "mediaType": "text/plain; charset=utf-8" });
    assert!(records(&relabelled, b"a\n1\n").is_err());

    // JSON that parses but is not a flat scalar table is refused before paging.
    let all = query(json!({ "kind": "artifact", "id": "self" }));
    for body in [
        r#"[1,2]"#,
        r#"[{"a":{"nested":1}}]"#,
        r#"[{"a":1},{"b":1}]"#,
        r#"[{"a":1},{"a":1,"b":2}]"#,
        r#"[{}]"#,
    ] {
        let rows = table("data.json", body).unwrap();
        assert_eq!(
            page(&all, "owner", rows, None).unwrap_err().status,
            400,
            "{body}"
        );
    }
}

#[test]
fn the_source_defaults_to_this_conversation() {
    let read = query(json!({ "kind": "conversation" }));
    assert_eq!(read.id, "self");
}
