use relate_common::{Decimal, Error, ErrorKind};

use crate::connection::Connection;
use crate::types::{
    AttributeKind, BindValue, CollectionKind, MissingType, ObjectImage, ObjectType, ObjectValue,
    TypeCatalog, TypeLookup, TypeOids, XML_TYPE, decode_object_with, encode_object,
    object_bind_wire, scalar_kind, toid_for,
};

const TYPE_CODE_SQL: &str = "select typecode from all_types where owner = :1 and type_name = :2";
const ATTRIBUTES_SQL: &str = "select attr_name, attr_type_owner, attr_type_name from all_type_attrs \
     where owner = :1 and type_name = :2 order by attr_no";
const COLLECTION_SQL: &str = "select coll_type, elem_type_owner, elem_type_name from all_coll_types \
     where owner = :1 and type_name = :2";
const PLSQL_TYPE_CODE_SQL: &str = "select typecode from all_plsql_types \
     where owner = :1 and package_name = :2 and type_name = :3";
const PLSQL_ATTRIBUTES_SQL: &str = "select attr_name, attr_type_owner, attr_type_package, attr_type_name \
     from all_plsql_type_attrs where owner = :1 and package_name = :2 and type_name = :3 order by attr_no";
const PLSQL_COLLECTION_SQL: &str = "select coll_type, elem_type_owner, elem_type_package, elem_type_name, index_by \
     from all_plsql_coll_types where owner = :1 and package_name = :2 and type_name = :3";
const ROW_TYPE_SQL: &str = "select column_name, data_type_owner, data_type from all_tab_cols \
     where owner = :1 and table_name = :2 and hidden_column = 'NO' order by column_id";
const TYPE_NAME_FOR_OID_SQL: &str =
    "select owner || '.' || type_name from all_types where type_oid = :1";
const TYPE_SHAPE_BLOCK: &str = "declare
    t_tds blob;
    t_instantiable varchar2(3);
    t_super_owner varchar2(128);
    t_super_name varchar2(128);
    t_attributes sys_refcursor;
    t_subtypes sys_refcursor;
begin
    :1 := dbms_pickler.get_type_shape(:2, :3, :4, t_tds, t_instantiable,
        t_super_owner, t_super_name, t_attributes, t_subtypes);
    if t_attributes%isopen then
        close t_attributes;
    end if;
    if t_subtypes%isopen then
        close t_subtypes;
    end if;
end;";
const ROW_TYPE_SUFFIX: &str = "%ROWTYPE";
const XML_TYPE_NAME: &str = "XMLTYPE";
const XML_TYPE_OWNERS: [&str; 2] = ["SYS", "PUBLIC"];
const INDEX_BY_INTEGER: [&str; 2] = ["PLS_INTEGER", "BINARY_INTEGER"];
const INDEX_BY_TEXT: &str = "VARCHAR2";
const MAX_TYPES: usize = 256;
const TYPE_OID_LEN: u32 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TypeIdentity {
    pub(crate) oid: Vec<u8>,
    pub(crate) version: u32,
}

enum TypeName<'a> {
    Sql {
        owner: &'a str,
        name: &'a str,
    },
    Plsql {
        owner: &'a str,
        package: &'a str,
        name: &'a str,
    },
    Row {
        owner: &'a str,
        table: &'a str,
    },
}

impl<'a> TypeName<'a> {
    fn parse(full_name: &'a str) -> Result<Self, Error> {
        let invalid = || {
            Error::encode(format!(
                "object type name {full_name} must be OWNER.TYPE, OWNER.PACKAGE.TYPE or OWNER.TABLE%ROWTYPE"
            ))
            .with_reached_server(false)
        };
        let parts: Vec<&str> = full_name.split('.').collect();
        match parts.as_slice() {
            [owner, name] => match name.strip_suffix(ROW_TYPE_SUFFIX) {
                Some(table) => Ok(Self::Row { owner, table }),
                None => Ok(Self::Sql { owner, name }),
            },
            [owner, package, name] => Ok(Self::Plsql {
                owner,
                package,
                name,
            }),
            _ => Err(invalid()),
        }
    }

    fn quoted(&self) -> String {
        match self {
            Self::Sql { owner, name } => format!("\"{owner}\".\"{name}\""),
            Self::Plsql {
                owner,
                package,
                name,
            } => format!("\"{owner}\".\"{package}\".\"{name}\""),
            Self::Row { owner, table } => format!("\"{owner}\".\"{table}\"{ROW_TYPE_SUFFIX}"),
        }
    }
}

impl Connection {
    pub async fn decode_object(&mut self, image: &ObjectImage) -> Result<ObjectValue, Error> {
        self.load_object_types(image.type_name()).await?;
        let mut value = self.decode_with_subtypes(image).await?;
        for xml in value.xml_lobs_mut() {
            if let ObjectValue::XmlLob(lob) = xml {
                let text = self.read_clob_to_end(lob).await;
                self.free_lob(lob.clone()).await?;
                *xml = ObjectValue::Xml(text?);
            }
        }
        Ok(value)
    }

    pub async fn read_xml(&mut self, image: &ObjectImage) -> Result<String, Error> {
        if image.type_name() != XML_TYPE {
            return Err(Error::decode(format!(
                "read_xml needs an XMLTYPE value but {} was given",
                image.type_name()
            )));
        }
        match self.decode_object(image).await? {
            ObjectValue::Xml(text) => Ok(text),
            _ => Err(Error::decode("XMLTYPE value did not decode to text")),
        }
    }

    async fn decode_with_subtypes(&mut self, image: &ObjectImage) -> Result<ObjectValue, Error> {
        for _ in 0..MAX_TYPES {
            let lookup = TypeLookup {
                catalog: &self.object_types,
                subtypes: &self.object_type_names,
            };
            match decode_object_with(image.image(), image.type_name(), &lookup) {
                Ok(value) => return Ok(value),
                Err((_, Some(MissingType::Oid(oid)))) => {
                    let name = self.type_name_for_oid(&oid).await?;
                    if !name.is_empty() {
                        self.load_object_types(&name).await?;
                    }
                    self.object_type_names.insert(oid, name);
                }
                Err((error, Some(MissingType::Name(name)))) => {
                    if self.object_types.contains_key(&name) {
                        return Err(error);
                    }
                    self.load_object_types(&name).await?;
                }
                Err((error, None)) => return Err(error),
            }
        }
        Err(unsupported("object value refers to too many subtypes"))
    }

    async fn type_name_for_oid(&mut self, oid: &[u8]) -> Result<String, Error> {
        let name: Option<String> = match self.query_opt(TYPE_NAME_FOR_OID_SQL, &[&oid]).await? {
            Some(row) => row.get(0)?,
            None => None,
        };
        Ok(name.unwrap_or_default())
    }

    pub fn clear_object_type_cache(&mut self) {
        self.object_types.clear();
        self.object_type_ids.clear();
        self.object_type_names.clear();
    }

    pub(crate) async fn resolve_object_binds(
        &mut self,
        binds: &mut [BindValue],
    ) -> Result<(), Error> {
        if !binds.iter().any(BindValue::needs_resolution) {
            return Ok(());
        }
        let saved = (
            self.is_busy,
            self.is_cancel_conclusive,
            self.is_lob_locator_mode,
        );
        self.is_busy = false;
        let result = self.resolve_pending_binds(binds).await;
        (
            self.is_busy,
            self.is_cancel_conclusive,
            self.is_lob_locator_mode,
        ) = saved;
        result
    }

    async fn resolve_pending_binds(&mut self, binds: &mut [BindValue]) -> Result<(), Error> {
        for bind in binds.iter_mut() {
            let Some(object) = bind.object.as_deref() else {
                continue;
            };
            if object.is_resolved() {
                continue;
            }
            let type_name = object.type_name.clone();
            let identity = self.type_identity(&type_name).await?;
            let image = match &object.value {
                Some(value) => Some(self.encode_bound_object(value, &type_name).await?),
                None => None,
            };
            let toid = toid_for(&identity.oid);
            bind.data = Some(object_bind_wire(&toid, image.as_deref()));
            if let Some(object) = bind.object.as_deref_mut() {
                object.type_oid = identity.oid;
                object.version = identity.version;
            }
        }
        Ok(())
    }

    async fn encode_bound_object(
        &mut self,
        value: &ObjectValue,
        type_name: &str,
    ) -> Result<Vec<u8>, Error> {
        let names = value.nested_type_names();
        if names.len() > MAX_TYPES {
            return Err(unsupported("object value uses too many object types"));
        }
        let mut oids = TypeOids::new();
        for name in names.iter().map(String::as_str).chain([type_name]) {
            self.load_object_types(name).await?;
            let identity = self.type_identity(name).await?;
            oids.insert(name.to_owned(), identity.oid);
        }
        encode_object(value, type_name, &self.object_types, &oids)
    }

    async fn type_identity(&mut self, full_name: &str) -> Result<TypeIdentity, Error> {
        if let Some(identity) = self.object_type_ids.get(full_name) {
            return Ok(identity.clone());
        }
        let quoted = TypeName::parse(full_name)?.quoted();
        let status = crate::Out::number();
        let oid = crate::Out::raw(TYPE_OID_LEN);
        let version = crate::Out::number();
        let values = self
            .call(TYPE_SHAPE_BLOCK, &[&status, &quoted, &oid, &version])
            .await?;
        let status: i64 = values.get(0)?;
        let oid: Option<Vec<u8>> = values.get(2)?;
        let version: Option<Decimal> = values.get(3)?;
        let oid = oid
            .filter(|oid| status == 0 && !oid.is_empty())
            .ok_or_else(|| unknown_type(full_name))?;
        let version = version
            .as_ref()
            .and_then(|version| u32::try_from(version).ok())
            .unwrap_or(1);
        let identity = TypeIdentity { oid, version };
        self.object_type_ids
            .insert(full_name.to_owned(), identity.clone());
        Ok(identity)
    }

    async fn load_object_types(&mut self, root: &str) -> Result<(), Error> {
        let mut pending = vec![root.to_owned()];
        let mut loaded = TypeCatalog::new();
        while let Some(name) = pending.pop() {
            if name == XML_TYPE
                || self.object_types.contains_key(&name)
                || loaded.contains_key(&name)
            {
                continue;
            }
            if loaded.len() >= MAX_TYPES {
                return Err(unsupported("object type graph has too many nested types"));
            }
            let object_type = self.describe_object_type(&name).await?;
            pending.extend(named_children(&object_type));
            loaded.insert(name, object_type);
        }
        self.object_types.extend(loaded);
        Ok(())
    }

    async fn describe_object_type(&mut self, full_name: &str) -> Result<ObjectType, Error> {
        match TypeName::parse(full_name)? {
            TypeName::Sql { owner, name } => self.describe_sql_type(full_name, owner, name).await,
            TypeName::Plsql {
                owner,
                package,
                name,
            } => {
                self.describe_plsql_type(full_name, owner, package, name)
                    .await
            }
            TypeName::Row { owner, table } => self.describe_row_type(full_name, owner, table).await,
        }
    }

    async fn describe_sql_type(
        &mut self,
        full_name: &str,
        owner: &str,
        name: &str,
    ) -> Result<ObjectType, Error> {
        let code: Option<String> = self
            .query_opt(TYPE_CODE_SQL, &[&owner, &name])
            .await?
            .ok_or_else(|| unknown_type(full_name))?
            .get(0)?;
        match code.as_deref() {
            Some("OBJECT") => {
                let rows = self.query(ATTRIBUTES_SQL, &[&owner, &name]).await?;
                let mut attributes = Vec::with_capacity(rows.len());
                for row in rows {
                    let attribute: String = row.get(0)?;
                    let kind = attribute_kind(row.get(1)?, None, row.get(2)?)?;
                    attributes.push((attribute, kind));
                }
                Ok(ObjectType::Object { attributes })
            }
            Some("COLLECTION") => {
                let row = self.query_one(COLLECTION_SQL, &[&owner, &name]).await?;
                let coll_type: String = row.get(0)?;
                Ok(ObjectType::Collection {
                    kind: collection_kind(&coll_type, None, full_name)?,
                    element: attribute_kind(row.get(1)?, None, row.get(2)?)?,
                })
            }
            other => Err(unsupported(&format!(
                "object type {full_name} has type code {other:?}"
            ))),
        }
    }

    async fn describe_plsql_type(
        &mut self,
        full_name: &str,
        owner: &str,
        package: &str,
        name: &str,
    ) -> Result<ObjectType, Error> {
        let code: Option<String> = self
            .query_opt(PLSQL_TYPE_CODE_SQL, &[&owner, &package, &name])
            .await?
            .ok_or_else(|| unknown_type(full_name))?
            .get(0)?;
        match code.as_deref() {
            Some("PL/SQL RECORD") => {
                let rows = self
                    .query(PLSQL_ATTRIBUTES_SQL, &[&owner, &package, &name])
                    .await?;
                let mut attributes = Vec::with_capacity(rows.len());
                for row in rows {
                    let attribute: String = row.get(0)?;
                    let kind = attribute_kind(row.get(1)?, row.get(2)?, row.get(3)?)?;
                    attributes.push((attribute, kind));
                }
                Ok(ObjectType::Object { attributes })
            }
            Some("COLLECTION") => {
                let row = self
                    .query_one(PLSQL_COLLECTION_SQL, &[&owner, &package, &name])
                    .await?;
                let coll_type: String = row.get(0)?;
                let index_by: Option<String> = row.get(4)?;
                Ok(ObjectType::Collection {
                    kind: collection_kind(&coll_type, index_by.as_deref(), full_name)?,
                    element: attribute_kind(row.get(1)?, row.get(2)?, row.get(3)?)?,
                })
            }
            other => Err(unsupported(&format!(
                "PL/SQL type {full_name} has type code {other:?}"
            ))),
        }
    }

    async fn describe_row_type(
        &mut self,
        full_name: &str,
        owner: &str,
        table: &str,
    ) -> Result<ObjectType, Error> {
        let rows = self.query(ROW_TYPE_SQL, &[&owner, &table]).await?;
        if rows.is_empty() {
            return Err(unknown_type(full_name));
        }
        let mut attributes = Vec::with_capacity(rows.len());
        for row in rows {
            let column: String = row.get(0)?;
            let data_type: String = row.get(2)?;
            let kind = attribute_kind(row.get(1)?, None, without_size(&data_type))?;
            attributes.push((column, kind));
        }
        Ok(ObjectType::Object { attributes })
    }
}

fn without_size(data_type: &str) -> String {
    match (data_type.find('('), data_type.find(')')) {
        (Some(start), Some(end)) if end > start => {
            format!("{}{}", &data_type[..start], &data_type[end + 1..])
        }
        _ => data_type.to_owned(),
    }
}

fn collection_kind(
    coll_type: &str,
    index_by: Option<&str>,
    full_name: &str,
) -> Result<CollectionKind, Error> {
    match coll_type {
        "VARYING ARRAY" => Ok(CollectionKind::Varray),
        "TABLE" => Ok(CollectionKind::NestedTable),
        "PL/SQL INDEX TABLE" if index_by.is_none_or(|index| INDEX_BY_INTEGER.contains(&index)) => {
            Ok(CollectionKind::IndexTable)
        }
        "PL/SQL INDEX TABLE" if index_by == Some(INDEX_BY_TEXT) => {
            Ok(CollectionKind::StringIndexTable)
        }
        "PL/SQL INDEX TABLE" => Err(unsupported(&format!(
            "associative array {full_name} is indexed by {}; only PLS_INTEGER, BINARY_INTEGER and VARCHAR2 keys are supported",
            index_by.unwrap_or_default()
        ))),
        other => Err(unsupported(&format!(
            "collection {full_name} has collection type {other}"
        ))),
    }
}

fn attribute_kind(
    owner: Option<String>,
    package: Option<String>,
    name: String,
) -> Result<AttributeKind, Error> {
    match (owner, package) {
        (Some(owner), None)
            if name == XML_TYPE_NAME && XML_TYPE_OWNERS.contains(&owner.as_str()) =>
        {
            Ok(AttributeKind::Named(XML_TYPE.to_owned()))
        }
        (Some(owner), Some(package)) => {
            Ok(AttributeKind::Named(format!("{owner}.{package}.{name}")))
        }
        (Some(owner), None) => Ok(AttributeKind::Named(format!("{owner}.{name}"))),
        (None, _) => scalar_kind(&name)
            .map(AttributeKind::Scalar)
            .ok_or_else(|| unsupported(&format!("object attribute type {name} is not supported"))),
    }
}

fn named_children(object_type: &ObjectType) -> Vec<String> {
    let kinds: Vec<&AttributeKind> = match object_type {
        ObjectType::Object { attributes } => attributes.iter().map(|(_, kind)| kind).collect(),
        ObjectType::Collection { element, .. } => vec![element],
    };
    kinds
        .into_iter()
        .filter_map(|kind| match kind {
            AttributeKind::Named(name) => Some(name.clone()),
            AttributeKind::Scalar(_) => None,
        })
        .collect()
}

fn unknown_type(full_name: &str) -> Error {
    unsupported(&format!(
        "object type {full_name} does not exist or is not visible to this user"
    ))
}

fn unsupported(message: &str) -> Error {
    Error::new(ErrorKind::Unsupported, message.to_owned()).with_connection_usable(true)
}
