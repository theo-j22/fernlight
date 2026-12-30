use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::OnceLock;

use dom_query::{Document, NodeId, NodeRef, Selection};
use regex::Regex;

/// The web pages a plugin has open. It refers to them, and to elements in them, by name. Pages are only read as text. Nothing in
/// them runs, and nothing they point to is loaded.
#[derive(Default)]
pub struct PluginPages {
    pages: HashMap<String, (Rc<Document>, Vec<String>)>,
    elements: HashMap<String, (Rc<Document>, NodeId)>,
    order: VecDeque<String>,
    count: usize,
}

const MOST_PAGES: usize = 8;
const MISSING: &str = "__UNDEFINED__";
const NONE: &str = "__NONE__";
const BLOCKS: [&str; 33] = [
    "address", "article", "br", "dd", "div", "dl", "dt", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hr", "li", "main", "nav", "ol", "option", "p", "pre", "section", "table",
    "td", "th", "tr", "ul", "tbody", "thead", "tfoot",
];

impl PluginPages {
    pub fn load(&mut self, html: &str) -> String {
        self.count += 1;
        let name = format!("p{}", self.count);
        self.pages.insert(name.clone(), (Rc::new(Document::from(html)), vec![]));
        self.order.push_back(name.clone());
        if self.order.len() > MOST_PAGES && let Some((_, elements)) = self.order.pop_front().and_then(|oldest| self.pages.remove(&oldest)) {
            for element in elements {
                self.elements.remove(&element);
            }
        }
        name
    }

    pub fn select(&mut self, page: &str, selector: &str) -> String {
        let Some((document, _)) = self.pages.get(page).cloned() else { return "[]".into() };
        // An unknown selector finds nothing, which plugins are prepared for.
        let found = document.try_select(selector).map(|s| s.nodes().iter().map(|n| n.id).collect()).unwrap_or_default();
        self.keep_all(page, &document, found)
    }

    pub fn find(&mut self, page: &str, element: &str, selector: &str) -> String {
        let Some((document, id)) = self.elements.get(element).cloned() else { return "[]".into() };
        let found = document.tree.get(&id).and_then(|node| Selection::from(node).try_select(selector).map(|s| s.nodes().iter().map(|n| n.id).collect())).unwrap_or_default();
        self.keep_all(page, &document, found)
    }

    fn keep_all(&mut self, page: &str, document: &Rc<Document>, found: Vec<NodeId>) -> String {
        let names: Vec<_> = found.into_iter().map(|id| self.keep(page, document, id)).collect();
        serde_json::to_string(&names).unwrap_or_default()
    }

    fn keep(&mut self, page: &str, document: &Rc<Document>, id: NodeId) -> String {
        self.count += 1;
        let name = format!("e{}", self.count);
        self.elements.insert(name.clone(), (document.clone(), id));
        if let Some((_, elements)) = self.pages.get_mut(page) {
            elements.push(name.clone());
        }
        name
    }

    pub fn text_of(&self, elements: &str) -> String {
        let texts = elements.split(',').filter_map(|e| self.elements.get(e)).filter_map(|(document, id)| document.tree.get(id).map(|n| readable(&n)));
        texts.collect::<Vec<_>>().join(" ")
    }

    /// What is inside an element, or the whole page if none is named.
    pub fn html(&self, page: &str, element: &str) -> String {
        if element.is_empty() {
            return self.pages.get(page).map(|(document, _)| document.html_root().html().to_string()).unwrap_or_default();
        }
        self.elements.get(element).and_then(|(document, id)| document.tree.get(id).map(|n| n.inner_html().to_string())).unwrap_or_default()
    }

    pub fn attribute(&self, element: &str, name: &str) -> String {
        let value = self.elements.get(element).and_then(|(document, id)| document.tree.get(id)?.attr(name).map(|v| v.to_string()));
        value.filter(|v| !v.is_empty()).unwrap_or_else(|| MISSING.into())
    }

    /// The element after this one, or the one before.
    pub fn beside(&mut self, page: &str, element: &str, after: bool) -> String {
        let Some((document, id)) = self.elements.get(element).cloned() else { return NONE.into() };
        let beside = document.tree.get(&id).and_then(|n| if after { n.next_element_sibling() } else { n.prev_element_sibling() }).map(|n| n.id);
        beside.map_or_else(|| NONE.into(), |id| self.keep(page, &document, id))
    }
}

/// The text as a reader sees it: without extra spaces, but with one between blocks.
fn readable(element: &NodeRef) -> String {
    static SPACES: OnceLock<Regex> = OnceLock::new();
    let mut text = String::new();
    for node in element.descendants_it() {
        if node.is_text() {
            if !node.parent().and_then(|p| p.node_name()).is_some_and(|n| matches!(&*n, "script" | "style")) {
                text += &node.text();
            }
        } else if node.node_name().is_some_and(|n| BLOCKS.contains(&&*n)) {
            text.push(' ');
        }
    }
    SPACES.get_or_init(|| Regex::new(r"\s+").unwrap()).replace_all(&text, " ").trim().into()
}
