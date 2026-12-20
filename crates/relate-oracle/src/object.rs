use relate_common::{Error, ErrorKind};

use crate::connection::Connection;
use crate::types::{
    AttributeKind, ObjectImage, ObjectType, ObjectValue, TypeCatalog, decode_object, scalar_kind,
};

const TYPE_CODE_SQL: &str = "select typecode from all_types where owner = :1 and type_name = :2";
const ATTRIBUTES_SQL: &str = "select attr_name, attr_type_owner, attr_type_name from all_type_attrs \
     where owner = :1 and type_name = :2 order by attr_no";
const COLLECTION_SQL: &str = "select elem_type_owner, elem_type_name from all_coll_types where owner = :1 and type_name = :2";
const XML_TYPE: &str = "SYS.XMLTYPE";
const XML_TYPE_NAME: &str = "XMLTYPE";
const XML_TYPE_OWNERS: [&str; 2] = ["SYS", "PUBLIC"];
const MAX_TYPES: usize = 256;

impl Connection {
    pub async fn decode_object(&mut self, image: &ObjectImage) -> Result<ObjectValue, Error> {
        self.load_object_types(image.type_name()).await?;
        decode_object(image.image(), image.type_name(), &self.object_types)
    }

    pub fn clear_object_type_cache(&mut self) {
        self.object_types.clear();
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
        let (owner, name) = full_name
            .split_once('.')
            .ok_or_else(|| Error::decode(format!("object type name {full_name} has no owner")))?;
        let code: Option<String> = self
            .query_opt(TYPE_CODE_SQL, &[&owner, &name])
            .await?
            .ok_or_else(|| {
                unsupported(&format!(
                    "object type {full_name} is not visible to this user"
                ))
            })?
            .get(0)?;
        match code.as_deref() {
            Some("OBJECT") => self.describe_attributes(owner, name).await,
            Some("COLLECTION") => self.describe_collection(owner, name).await,
            other => Err(unsupported(&format!(
                "object type {full_name} has type code {other:?}"
            ))),
        }
    }

    async fn describe_attributes(&mut self, owner: &str, name: &str) -> Result<ObjectType, Error> {
        let rows = self.query(ATTRIBUTES_SQL, &[&owner, &name]).await?;
        let mut attributes = Vec::with_capacity(rows.len());
        for row in rows {
            let attribute: String = row.get(0)?;
            let kind = attribute_kind(row.get(1)?, row.get(2)?)?;
            attributes.push((attribute, kind));
        }
        Ok(ObjectType::Object { attributes })
    }

    async fn describe_collection(&mut self, owner: &str, name: &str) -> Result<ObjectType, Error> {
        let row = self.query_one(COLLECTION_SQL, &[&owner, &name]).await?;
        Ok(ObjectType::Collection {
            is_index_table: false,
            element: attribute_kind(row.get(0)?, row.get(1)?)?,
        })
    }
}

fn attribute_kind(owner: Option<String>, name: String) -> Result<AttributeKind, Error> {
    match owner {
        Some(owner) if name == XML_TYPE_NAME && XML_TYPE_OWNERS.contains(&owner.as_str()) => {
            Ok(AttributeKind::Named(XML_TYPE.to_owned()))
        }
        Some(owner) => Ok(AttributeKind::Named(format!("{owner}.{name}"))),
        None => scalar_kind(&name)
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

fn unsupported(message: &str) -> Error {
    Error::new(ErrorKind::Unsupported, message.to_owned()).with_connection_usable(true)
}
