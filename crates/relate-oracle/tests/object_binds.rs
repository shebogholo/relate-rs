#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use relate_common::{ConnectionState, Decimal, ErrorKind};
use relate_oracle::{Connection, InOut, ObjectImage, ObjectValue, Out, OutObject, Timestamp};

const OWNER: &str = "RELATE";

struct Schema {
    names: Vec<String>,
    tables: Vec<String>,
}

impl Schema {
    fn qualified(&self, index: usize) -> String {
        format!("{OWNER}.{}", self.names[index])
    }

    async fn remove(&self, conn: &mut Connection) {
        for table in &self.tables {
            conn.execute(&format!("drop table {table} purge"), &[])
                .await
                .unwrap();
        }
        for name in self.names.iter().rev() {
            let kind = if name.ends_with("_PKG") {
                "package"
            } else {
                "type"
            };
            let force = if kind == "type" { " force" } else { "" };
            conn.execute(&format!("drop {kind} {name}{force}"), &[])
                .await
                .unwrap();
        }
    }
}

fn number(value: i64) -> ObjectValue {
    ObjectValue::Number(Decimal::from(value))
}

fn text(value: &str) -> ObjectValue {
    ObjectValue::Text(value.to_owned())
}

async fn create_shape_types(conn: &mut Connection) -> Schema {
    let base = common::unique_name("OB").to_uppercase();
    let names = vec![
        format!("{base}_P"),
        format!("{base}_L"),
        format!("{base}_N"),
        format!("{base}_S"),
    ];
    for ddl in [
        format!(
            "create or replace type {} as object (x number, y binary_double, label varchar2(20), seen_on date)",
            names[0]
        ),
        format!(
            "create or replace type {} as table of {}",
            names[1], names[0]
        ),
        format!(
            "create or replace type {} as varray(10) of number",
            names[2]
        ),
        format!(
            "create or replace type {} as object (name nvarchar2(30), origin {}, corners {}, sizes {})",
            names[3], names[0], names[1], names[2]
        ),
    ] {
        conn.execute(&ddl, &[]).await.unwrap();
    }
    Schema {
        names,
        tables: Vec::new(),
    }
}

fn point(schema: &Schema, x: i64, label: Option<&str>) -> ObjectValue {
    ObjectValue::object(
        schema.qualified(0),
        vec![
            ("X", number(x)),
            ("Y", ObjectValue::Float(2.5)),
            ("LABEL", label.map_or(ObjectValue::Null, text)),
            (
                "SEEN_ON",
                ObjectValue::Timestamp(Timestamp::new(2024, 2, 29, 13, 45, 1, 0)),
            ),
        ],
    )
}

fn shape(schema: &Schema) -> ObjectValue {
    ObjectValue::object(
        schema.qualified(3),
        vec![
            ("NAME", text("ünïcode")),
            ("ORIGIN", point(schema, 1, Some("origin"))),
            (
                "CORNERS",
                ObjectValue::collection(
                    schema.qualified(1),
                    vec![point(schema, 3, None), ObjectValue::Null],
                ),
            ),
            (
                "SIZES",
                ObjectValue::collection(schema.qualified(2), vec![number(5), ObjectValue::Null]),
            ),
        ],
    )
}

#[tokio::test]
async fn should_returnSameObject_when_nestedObjectIsBoundInAndReadBackOut() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_shape_types(&mut conn).await;
    let value = shape(&schema);
    let out = OutObject::new(schema.qualified(3));
    let sql = format!("declare v {} := :1; begin :2 := v; end;", schema.names[3]);

    let values = conn.call(&sql, &[&value, &out]).await.unwrap();
    let image: ObjectImage = values.get(1).unwrap();
    let decoded = conn.decode_object(&image).await.unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(decoded, value);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_storeAndFetchObject_when_boundIntoInsert() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let mut schema = create_shape_types(&mut conn).await;
    let table = format!("{}_T", schema.names[3]);
    conn.execute(
        &format!(
            "create table {table} (id number, shape {}) nested table shape.corners store as {table}_C",
            schema.names[3]
        ),
        &[],
    )
    .await
    .unwrap();
    schema.tables.push(table.clone());
    let mut value = shape(&schema);
    if let ObjectValue::Object { attributes, .. } = &mut value {
        attributes[2].1 =
            ObjectValue::collection(schema.qualified(1), vec![point(&schema, 3, None)]);
    }

    conn.execute(&format!("insert into {table} values (1, :1)"), &[&value])
        .await
        .unwrap();
    let row = conn
        .query_one(
            &format!("select t.shape, t.shape.origin.label from {table} t"),
            &[],
        )
        .await
        .unwrap();
    let decoded = conn
        .decode_object(&row.get::<ObjectImage>(0).unwrap())
        .await
        .unwrap();
    let label: String = row.get(1).unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(decoded, value);
    assert_eq!(label, "origin");
}

#[tokio::test]
async fn should_returnChangedCollection_when_boundInOut() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_shape_types(&mut conn).await;
    let sizes = ObjectValue::collection(schema.qualified(2), vec![number(1), ObjectValue::Null]);
    let in_out = InOut::new(&sizes, 0);
    let sql = format!(
        "declare v {} := :1; begin v.extend; v(v.count) := v.count; :1 := v; end;",
        schema.names[2]
    );

    let values = conn.call(&sql, &[&in_out]).await.unwrap();
    let decoded = conn
        .decode_object(&values.get::<ObjectImage>(0).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(
        decoded.elements().unwrap(),
        &[number(1), ObjectValue::Null, number(3)]
    );
}

#[tokio::test]
async fn should_returnNone_when_outObjectIsAssignedNull() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_shape_types(&mut conn).await;
    let out = OutObject::new(schema.qualified(0));

    let values = conn.call("begin :1 := null; end;", &[&out]).await.unwrap();
    let image: Option<ObjectImage> = values.get(0).unwrap();
    schema.remove(&mut conn).await;

    assert!(image.is_none());
    assert_eq!(conn.state(), ConnectionState::Ready);
}

async fn create_package(conn: &mut Connection) -> Schema {
    let base = common::unique_name("OK").to_uppercase();
    let table = format!("{base}_T");
    let package = format!("{base}_PKG");
    conn.execute(
        &format!("create table {table} (id number, name varchar2(20), born date)"),
        &[],
    )
    .await
    .unwrap();
    conn.execute(
        &format!(
            "create or replace package {package} as
                type int_map is table of varchar2(30) index by pls_integer;
                type text_map is table of number index by varchar2(30);
                type rec is record (a number, b varchar2(10), c pls_integer, d boolean);
                type recs is table of rec index by binary_integer;
            end;"
        ),
        &[],
    )
    .await
    .unwrap();
    Schema {
        names: vec![package],
        tables: vec![table],
    }
}

#[tokio::test]
async fn should_returnChangedMap_when_associativeArrayIndexedByIntegerIsBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_package(&mut conn).await;
    let package = schema.qualified(0);
    let map = ObjectValue::indexed(
        format!("{package}.INT_MAP"),
        vec![(7, text("seven")), (-5, text("minus five"))],
    );
    let out = OutObject::new(format!("{package}.INT_MAP"));
    let sql = format!(
        "declare m {package}.int_map := :1; begin m(m.last + 1) := 'next'; m(-5) := null; :2 := m; end;"
    );

    let values = conn.call(&sql, &[&map, &out]).await.unwrap();
    let decoded = conn
        .decode_object(&values.get::<ObjectImage>(1).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(
        decoded.entries().unwrap(),
        &[
            (-5, ObjectValue::Null),
            (7, text("seven")),
            (8, text("next"))
        ]
    );
}

#[tokio::test]
async fn should_returnChangedMap_when_associativeArrayIndexedByVarcharIsBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_package(&mut conn).await;
    let package = schema.qualified(0);
    let map = ObjectValue::keyed(
        format!("{package}.TEXT_MAP"),
        vec![("b".into(), number(2)), ("a".into(), number(1))],
    );
    let out = OutObject::new(format!("{package}.TEXT_MAP"));
    let sql = format!(
        "declare m {package}.text_map := :1; begin m('c') := m('a') + m('b'); :2 := m; end;"
    );

    let values = conn.call(&sql, &[&map, &out]).await.unwrap();
    let decoded = conn
        .decode_object(&values.get::<ObjectImage>(1).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(
        decoded.keyed_entries().unwrap(),
        &[
            ("a".to_owned(), number(1)),
            ("b".to_owned(), number(2)),
            ("c".to_owned(), number(3))
        ]
    );
}

#[tokio::test]
async fn should_returnChangedRecords_when_recordTypesAreBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_package(&mut conn).await;
    let package = schema.qualified(0);
    let record = |a: i64, b: Option<&str>, d: Option<bool>| {
        ObjectValue::object(
            format!("{package}.REC"),
            vec![
                ("A", number(a)),
                ("B", b.map_or(ObjectValue::Null, text)),
                ("C", number(a * 10)),
                ("D", d.map_or(ObjectValue::Null, ObjectValue::Bool)),
            ],
        )
    };
    let records = ObjectValue::indexed(
        format!("{package}.RECS"),
        vec![
            (1, record(1, Some("one"), Some(true))),
            (4, record(4, None, None)),
        ],
    );
    let out = OutObject::new(format!("{package}.RECS"));
    let sql = format!(
        "declare r {package}.recs := :1; begin r(1).d := not r(1).d; r(9) := r(4); r(9).a := 9; :2 := r; end;"
    );

    let values = conn.call(&sql, &[&records, &out]).await.unwrap();
    let decoded = conn
        .decode_object(&values.get::<ObjectImage>(1).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    let mut nine = record(4, None, None);
    if let ObjectValue::Object { attributes, .. } = &mut nine {
        attributes[0].1 = number(9);
    }
    assert_eq!(
        decoded.entries().unwrap(),
        &[
            (1, record(1, Some("one"), Some(false))),
            (4, record(4, None, None)),
            (9, nine)
        ]
    );
}

#[tokio::test]
async fn should_returnChangedRow_when_rowTypeIsBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_package(&mut conn).await;
    let table = schema.tables[0].clone();
    let row_type = format!("{OWNER}.{table}%ROWTYPE");
    let row = ObjectValue::object(
        row_type.clone(),
        vec![
            ("ID", number(41)),
            ("NAME", text("row")),
            (
                "BORN",
                ObjectValue::Timestamp(Timestamp::new(2000, 1, 2, 3, 4, 5, 0)),
            ),
        ],
    );
    let out = OutObject::new(row_type.clone());
    let sql = format!("declare r {table}%rowtype := :1; begin r.id := r.id + 1; :2 := r; end;");

    let values = conn.call(&sql, &[&row, &out]).await.unwrap();
    let decoded = conn
        .decode_object(&values.get::<ObjectImage>(1).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(decoded.attribute("ID"), Some(&number(42)));
    assert_eq!(decoded.attribute("NAME"), Some(&text("row")));
    assert_eq!(
        decoded.attribute("BORN"),
        Some(&ObjectValue::Timestamp(Timestamp::new(
            2000, 1, 2, 3, 4, 5, 0
        )))
    );
}

async fn create_hierarchy(conn: &mut Connection) -> Schema {
    let base = common::unique_name("OH").to_uppercase();
    let names = vec![
        format!("{base}_B"),
        format!("{base}_D"),
        format!("{base}_L"),
        format!("{base}_H"),
    ];
    for ddl in [
        format!(
            "create or replace type {} as object (x number, label varchar2(20)) not final",
            names[0]
        ),
        format!(
            "create or replace type {} under {} (z number)",
            names[1], names[0]
        ),
        format!(
            "create or replace type {} as table of {}",
            names[2], names[0]
        ),
        format!(
            "create or replace type {} as object (item {})",
            names[3], names[0]
        ),
    ] {
        conn.execute(&ddl, &[]).await.unwrap();
    }
    Schema {
        names,
        tables: Vec::new(),
    }
}

fn base_value(schema: &Schema, x: i64) -> ObjectValue {
    ObjectValue::object(
        schema.qualified(0),
        vec![("X", number(x)), ("LABEL", text("base"))],
    )
}

fn derived_value(schema: &Schema, x: i64) -> ObjectValue {
    ObjectValue::object(
        schema.qualified(1),
        vec![
            ("X", number(x)),
            ("LABEL", text("derived")),
            ("Z", number(x * 100)),
        ],
    )
}

#[tokio::test]
async fn should_decodeActualSubtype_when_columnHoldsSubtypeInstances() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_hierarchy(&mut conn).await;
    let sql = format!(
        "select {d}(1, 'derived', 100), {l}({b}(2, 'base'), {d}(3, 'derived', 300)) from dual",
        b = schema.names[0],
        d = schema.names[1],
        l = schema.names[2]
    );

    let row = conn.query_one(&sql, &[]).await.unwrap();
    let single = conn
        .decode_object(&row.get::<ObjectImage>(0).unwrap())
        .await
        .unwrap();
    let list = conn
        .decode_object(&row.get::<ObjectImage>(1).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(single, derived_value(&schema, 1));
    assert_eq!(
        list.elements().unwrap(),
        &[base_value(&schema, 2), derived_value(&schema, 3)]
    );
}

#[tokio::test]
async fn should_passActualSubtype_when_subtypeValuesAreBound() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_hierarchy(&mut conn).await;
    let single = derived_value(&schema, 1);
    let list = ObjectValue::collection(
        schema.qualified(2),
        vec![base_value(&schema, 2), derived_value(&schema, 3)],
    );
    let kinds = Out::varchar(100);
    let out = OutObject::new(schema.qualified(2));
    let sql = format!(
        "declare
            one {b} := :1;
            many {l} := :2;
            kinds varchar2(100);
        begin
            kinds := case when one is of ({d}) then treat(one as {d}).z end;
            for i in 1 .. many.count loop
                kinds := kinds || ',' || case when many(i) is of ({d}) then 'D' else 'B' end;
            end loop;
            :3 := kinds;
            :4 := many;
        end;",
        b = schema.names[0],
        d = schema.names[1],
        l = schema.names[2]
    );

    let values = conn
        .call(&sql, &[&single, &list, &kinds, &out])
        .await
        .unwrap();
    let kinds: String = values.get(2).unwrap();
    let returned = conn
        .decode_object(&values.get::<ObjectImage>(3).unwrap())
        .await
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(kinds, "100,B,D");
    assert_eq!(returned, list);
}

#[tokio::test]
async fn should_returnUnsupportedAndStayReady_when_embeddedAttributeHoldsSubtype() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let schema = create_hierarchy(&mut conn).await;
    let holder = ObjectValue::object(
        schema.qualified(3),
        vec![("ITEM", derived_value(&schema, 1))],
    );
    let sql = format!("declare h {} := :1; begin null; end;", schema.names[3]);

    let error = conn.call(&sql, &[&holder]).await.unwrap_err();
    let state = conn.state();
    let still_works: i64 = conn
        .query_one("select 1 from dual", &[])
        .await
        .unwrap()
        .get(0)
        .unwrap();
    schema.remove(&mut conn).await;

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(state, ConnectionState::Ready);
    assert_eq!(still_works, 1);
}

#[tokio::test]
async fn should_returnUnsupportedAndStayReady_when_typeDoesNotExist() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let value = ObjectValue::object(format!("{OWNER}.NO_SUCH_TYPE_XYZ"), vec![("X", number(1))]);

    let error = conn
        .call("begin if :1 is null then null; end if; end;", &[&value])
        .await
        .unwrap_err();

    assert_eq!(error.kind(), ErrorKind::Unsupported);
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_readXmlText_when_xmltypeIsStoredAsClob() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let table = common::unique_name("OX").to_uppercase();
    conn.execute(
        &format!("create table {table} (doc xmltype) xmltype column doc store as clob"),
        &[],
    )
    .await
    .unwrap();
    conn.execute(
        &format!("insert into {table} values (xmltype('<doc><item>stored as clob</item></doc>'))"),
        &[],
    )
    .await
    .unwrap();

    let row = conn
        .query_one(&format!("select doc from {table}"), &[])
        .await
        .unwrap();
    let as_string = row.get::<String>(0).unwrap_err();
    let text = conn
        .read_xml(&row.get::<ObjectImage>(0).unwrap())
        .await
        .unwrap();
    conn.execute(&format!("drop table {table} purge"), &[])
        .await
        .unwrap();

    assert_eq!(as_string.kind(), ErrorKind::Unsupported);
    assert!(text.contains("<item>stored as clob</item>"), "{text}");
    assert_eq!(conn.state(), ConnectionState::Ready);
}

#[tokio::test]
async fn should_insertEveryRow_when_objectsAreBoundInBatch() {
    let Some(mut conn) = common::connect().await else {
        return;
    };
    let mut schema = create_shape_types(&mut conn).await;
    let table = format!("{}_T", schema.names[0]);
    conn.execute(
        &format!("create table {table} (id number, p {})", schema.names[0]),
        &[],
    )
    .await
    .unwrap();
    schema.tables.push(table.clone());
    let first = point(&schema, 1, Some("one"));
    let second = point(&schema, 2, None);
    let sql = format!("insert into {table} values (:1, :2)");

    let outcome = conn
        .execute_many(&sql, &[&[&1i64, &first], &[&2i64, &second]])
        .await
        .unwrap();
    let rows = conn
        .query(&format!("select p from {table} order by id"), &[])
        .await
        .unwrap();
    let mut decoded = Vec::new();
    for row in rows {
        decoded.push(
            conn.decode_object(&row.get::<ObjectImage>(0).unwrap())
                .await
                .unwrap(),
        );
    }
    schema.remove(&mut conn).await;

    assert_eq!(outcome.row_counts.iter().sum::<u64>(), 2);
    assert_eq!(decoded, vec![first, second]);
}
