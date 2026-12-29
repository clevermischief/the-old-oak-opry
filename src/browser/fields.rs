//! Ask Chromium which controls accept text and where they are painted. Never request their values.
use super::cdp::{Pipe, invalid};
use serde::Serialize;
use serde_json::{Value, json};
use std::io;

const EDITABLE: &str = ":is(input:not([type]),input[type=''],input[type=text i],input[type=search i],input[type=email i],input[type=url i],input[type=tel i],input[type=password i],textarea,[contenteditable=''],[contenteditable=true i],[contenteditable=plaintext-only i]):not(:disabled):not([readonly])";
const PASSWORD: &str = "input[type=password i]";

#[derive(Serialize)]
pub(super) struct Field {
    id: u64,
    password: bool,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Default)]
pub(super) struct Fields {
    document: u64,
    editing: Option<(u64, bool, u64)>,
}

impl Fields {
    async fn root(&mut self, pipe: &mut Pipe) -> io::Result<u64> {
        if self.document == 0 {
            let result = pipe.call("DOM.getDocument", json!({"depth":0})).await?;
            self.document = result["root"]["nodeId"].as_u64().ok_or_else(invalid)?;
        }
        Ok(self.document)
    }

    async fn matches(&mut self, pipe: &mut Pipe, selector: &str) -> io::Result<Vec<u64>> {
        let root = self.root(pipe).await?;
        let result = pipe.call("DOM.querySelectorAll", json!({"nodeId":root,"selector":selector})).await?;
        Ok(result["nodeIds"].as_array().ok_or_else(invalid)?.iter().filter_map(Value::as_u64).collect())
    }

    pub async fn picture(&mut self, pipe: &mut Pipe, offset: f64, extent: f64) -> io::Result<Vec<Field>> {
        let nodes = self.matches(pipe, EDITABLE).await?;
        if nodes.is_empty() {
            return Ok(vec![]);
        }
        let passwords = self.matches(pipe, PASSWORD).await?;
        let mut fields = Vec::new();
        for id in nodes.into_iter().take(96) {
            let model = match pipe.call("DOM.getBoxModel", json!({"nodeId":id})).await {
                Ok(result) => result,
                Err(e) if e.kind() == io::ErrorKind::InvalidInput => continue, // Hidden or removed.
                Err(e) => return Err(e),
            };
            if let Some(field) = bounds(&model, id, passwords.contains(&id), offset, extent) {
                fields.push(field);
            }
        }
        Ok(fields)
    }

    async fn focused(&mut self, pipe: &mut Pipe, id: u64) -> io::Result<bool> {
        if self.matches(pipe, &format!("{EDITABLE}:focus")).await?.as_slice() != [id] {
            return Err(invalid());
        }
        Ok(self.matches(pipe, "input[type=password i]:focus").await?.contains(&id))
    }

    pub async fn begin(&mut self, pipe: &mut Pipe, id: u64, token: u64) -> io::Result<Value> {
        let password = self.focused(pipe, id).await?;
        self.editing = Some((id, password, token));
        Ok(json!({"ok":true,"edit":token,"password":password}))
    }

    pub async fn check(&mut self, pipe: &mut Pipe, edit: u64) -> io::Result<()> {
        let (id, password, token) = self.editing.ok_or_else(invalid)?;
        if edit != token || self.focused(pipe, id).await? != password {
            return Err(invalid());
        }
        Ok(())
    }

    pub fn blur(&mut self) {
        self.editing = None;
    }
}

fn bounds(model: &Value, id: u64, password: bool, offset: f64, extent: f64) -> Option<Field> {
    let quad = model["model"]["border"].as_array()?;
    let number = |i: usize| quad.get(i)?.as_f64();
    let (x, y) = (number(0)?, number(1)? + offset);
    let (width, height) = (number(4)? - x, number(5)? + offset - y);
    (width > 0.0 && height > 0.0 && y < extent && y + height > 0.0).then_some(Field { id, password, x, y, width, height })
}
