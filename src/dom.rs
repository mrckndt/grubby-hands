//! Small DOM helpers over `html5ever` + `markup5ever_rcdom`.

use std::cell::RefCell;
use std::rc::Rc;

use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever::{Attribute, LocalName, QualName, ns};
use markup5ever_rcdom::{Handle, Node, NodeData, RcDom, SerializableHandle};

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

fn strip_css_priority(value: &str) -> &str {
    let trimmed = value.trim();
    if let Some(bang) = trimmed.rfind('!')
        && trimmed[bang + 1..].trim().eq_ignore_ascii_case("important")
    {
        return trimmed[..bang].trim_end();
    }
    trimmed
}

/// Whether an inline `style` attribute declares `display: none` or `visibility: hidden`.
pub(crate) fn style_declares_hidden(style: &str) -> bool {
    for declaration in style.split(';') {
        let Some((prop, value)) = declaration.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = strip_css_priority(value).to_ascii_lowercase();
        let first_token = value.split_whitespace().next().unwrap_or("");
        if prop == "display" && first_token == "none" {
            return true;
        }
        if prop == "visibility" && first_token == "hidden" {
            return true;
        }
    }
    false
}

/// Whether an element is hidden by the `hidden` attribute or inline CSS.
pub(crate) fn is_hidden_element(node: &Handle) -> bool {
    get_attr(node, "hidden").is_some()
        || get_attr(node, "style")
            .as_deref()
            .is_some_and(style_declares_hidden)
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
    // Move the children out before dropping `node`: rcdom's `Drop` recursively
    // clears descendants, which would wipe children now shared with `parent`.
    let children: Vec<Handle> = std::mem::take(&mut *node.children.borrow_mut());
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
    for child in &children {
        child.parent.set(Some(std::rc::Rc::downgrade(&parent)));
    }
    node.parent.set(None);
}

/// Create a detached HTML element node.
pub(crate) fn create_element(tag: &str) -> Handle {
    Node::new(NodeData::Element {
        name: QualName::new(None, ns!(html), LocalName::from(tag)),
        attrs: RefCell::new(Vec::new()),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    })
}

/// Append a detached node as the last child of `parent`.
pub(crate) fn append_child(parent: &Handle, child: Handle) {
    child.parent.set(Some(Rc::downgrade(parent)));
    parent.children.borrow_mut().push(child);
}

/// Insert a detached node at `index` among `parent`'s children.
pub(crate) fn insert_child(parent: &Handle, index: usize, child: Handle) {
    child.parent.set(Some(Rc::downgrade(parent)));
    let mut children = parent.children.borrow_mut();
    let index = index.min(children.len());
    children.insert(index, child);
}

/// Replace `node` in its parent with `replacement`.
pub(crate) fn replace_node(node: &Handle, replacement: Handle) -> bool {
    let Some(parent) = parent_of(node) else {
        return false;
    };
    replacement.parent.set(Some(Rc::downgrade(&parent)));
    let mut children = parent.children.borrow_mut();
    let Some(pos) = children.iter().position(|child| Rc::ptr_eq(child, node)) else {
        return false;
    };
    children[pos] = replacement;
    drop(children);
    node.parent.set(None);
    true
}

/// Replace an element node with a text node, escaping handled by serialization.
pub(crate) fn replace_with_text(node: &Handle, text: &str) -> bool {
    if parent_of(node).is_none() {
        return false;
    }
    // Drop the old subtree without letting rcdom's recursive Drop affect any
    // descendants shared elsewhere.
    let old_children = std::mem::take(&mut *node.children.borrow_mut());
    drop(old_children);
    let text_node = Node::new(NodeData::Text {
        contents: RefCell::new(text.to_string().into()),
    });
    replace_node(node, text_node)
}

/// Rename an element node, preserving its attributes and children.
pub(crate) fn rename_element(node: &Handle, new_tag: &str) -> bool {
    if parent_of(node).is_none() {
        return false;
    }
    let NodeData::Element {
        attrs,
        template_contents,
        ..
    } = &node.data
    else {
        return false;
    };
    if template_contents.borrow().is_some() {
        return false;
    }
    let attrs = attrs.borrow().clone();
    let renamed = Node::new(NodeData::Element {
        name: QualName::new(None, ns!(html), LocalName::from(new_tag)),
        attrs: RefCell::new(attrs),
        template_contents: RefCell::new(None),
        mathml_annotation_xml_integration_point: false,
    });
    let children = std::mem::take(&mut *node.children.borrow_mut());
    for child in &children {
        child.parent.set(Some(Rc::downgrade(&renamed)));
        renamed.children.borrow_mut().push(child.clone());
    }
    drop(children);
    replace_node(node, renamed)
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
