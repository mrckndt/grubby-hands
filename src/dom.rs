//! Small DOM helpers over `html5ever` + `markup5ever_rcdom`.

use std::rc::Rc;

use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever::{Attribute, LocalName, QualName, ns};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

/// Parse an HTML document into an `RcDom`.
pub(crate) fn parse_document_html(html: &str) -> RcDom {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts::default(),
        ..Default::default()
    };
    parse_document(RcDom::default(), opts).one(html)
}

/// Parse an HTML body fragment into an `RcDom` (wrapped in html/body).
pub(crate) fn parse_fragment_html(fragment: &str) -> RcDom {
    parse_document_html(&format!(
        "<!DOCTYPE html><html><head></head><body>{fragment}</body></html>"
    ))
}

/// Local (lowercase) element name, when the node is an element.
pub(crate) fn element_name(node: &Handle) -> Option<String> {
    match &node.data {
        NodeData::Element { name, .. } => {
            let local: &str = &name.local;
            Some(local.to_ascii_lowercase())
        }
        _ => None,
    }
}

/// Whether a node is an element with the given lowercase local name.
pub(crate) fn is_element(node: &Handle, tag: &str) -> bool {
    match &node.data {
        NodeData::Element { name, .. } => {
            let local: &str = &name.local;
            local.eq_ignore_ascii_case(tag)
        }
        _ => false,
    }
}

/// Read an attribute value (HTML attribute names are matched case-insensitively).
pub(crate) fn get_attr(node: &Handle, name: &str) -> Option<String> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|attr| {
                let local: &str = &attr.name.local;
                local.eq_ignore_ascii_case(name)
            })
            .map(|attr| attr.value.to_string()),
        _ => None,
    }
}

/// Set (or replace) an attribute value on an element.
pub(crate) fn set_attr(node: &Handle, name: &str, value: &str) {
    if let NodeData::Element { attrs, .. } = &node.data {
        let mut attrs = attrs.borrow_mut();
        if let Some(attr) = attrs.iter_mut().find(|attr| {
            let local: &str = &attr.name.local;
            local.eq_ignore_ascii_case(name)
        }) {
            attr.value = value.into();
        } else {
            attrs.push(Attribute {
                name: QualName::new(None, ns!(), LocalName::from(name)),
                value: value.into(),
            });
        }
    }
}

/// Remove an attribute if present.
pub(crate) fn remove_attr(node: &Handle, name: &str) {
    if let NodeData::Element { attrs, .. } = &node.data {
        attrs.borrow_mut().retain(|attr| {
            let local: &str = &attr.name.local;
            !local.eq_ignore_ascii_case(name)
        });
    }
}

/// Parent handle of a node, if any.
pub(crate) fn parent_of(node: &Handle) -> Option<Handle> {
    let weak = node.parent.take();
    let parent = weak.as_ref().and_then(std::rc::Weak::upgrade);
    node.parent.set(weak);
    parent
}

/// Detach a node from its parent.
pub(crate) fn detach(node: &Handle) {
    if let Some(parent) = parent_of(node) {
        parent
            .children
            .borrow_mut()
            .retain(|child| !Rc::ptr_eq(child, node));
    }
}

/// First element with the given lowercase local name found in pre-order.
pub(crate) fn find_first(root: &Handle, tag: &str) -> Option<Handle> {
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        if is_element(&node, tag) {
            return Some(node);
        }
        if matches!(node.data, NodeData::Element { .. }) || matches!(node.data, NodeData::Document)
        {
            let children = node.children.borrow();
            for child in children.iter().rev() {
                stack.push(child.clone());
            }
        }
    }
    None
}

/// Body element of a parsed document, falling back to the document node.
pub(crate) fn body_handle(dom: &RcDom) -> Handle {
    find_first(&dom.document, "body").unwrap_or_else(|| dom.document.clone())
}

/// Serialize a node's children as HTML.
pub(crate) fn serialize_children(node: &Handle) -> String {
    let mut bytes = Vec::new();
    let opts = html5ever::serialize::SerializeOpts {
        traversal_scope: html5ever::serialize::TraversalScope::ChildrenOnly(None),
        ..Default::default()
    };
    if html5ever::serialize::serialize(&mut bytes, &SerializableHandle::from(node.clone()), opts)
        .is_err()
    {
        return String::new();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Replace a node with its children in its parent.
pub(crate) fn unwrap(node: &Handle) {
    let Some(parent) = parent_of(node) else {
        return;
    };
    let children: Vec<Handle> = node.children.borrow().iter().cloned().collect();
    {
        let mut parent_children = parent.children.borrow_mut();
        let Some(pos) = parent_children
            .iter()
            .position(|child| std::rc::Rc::ptr_eq(child, node))
        else {
            return;
        };
        parent_children.splice(pos..pos + 1, children.iter().cloned());
    }
    for child in children {
        child.parent.set(Some(std::rc::Rc::downgrade(&parent)));
    }
    node.parent.set(None);
}

/// Collect all descendant elements (excluding `root` itself) in document order.
pub(crate) fn descendants(root: &Handle) -> Vec<Handle> {
    let mut out = Vec::new();
    let mut stack: Vec<Handle> = {
        let children = root.children.borrow();
        children.iter().rev().cloned().collect()
    };
    while let Some(node) = stack.pop() {
        if matches!(node.data, NodeData::Element { .. }) {
            out.push(node.clone());
        }
        let children = node.children.borrow();
        for child in children.iter().rev() {
            stack.push(child.clone());
        }
    }
    out
}

/// Collect all descendant text nodes in document order.
pub(crate) fn text_collect(root: &Handle) -> String {
    let mut out = String::new();
    let mut stack = vec![root.clone()];
    while let Some(node) = stack.pop() {
        match &node.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            _ => {
                let children = node.children.borrow();
                for child in children.iter().rev() {
                    stack.push(child.clone());
                }
            }
        }
    }
    out
}
