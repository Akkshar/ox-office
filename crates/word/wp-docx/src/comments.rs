//! Comments added or deleted while editing, applied to `comments.xml` on save.
//!
//! A comment counts as present while its anchor is in the text, so undoing an addition or a
//! deletion needs no bookkeeping here: on save, added comments are written only if still
//! anchored and deleted ones removed only if no longer anchored.

use std::collections::HashSet;

use wp_model::{Block, Comment, Document, comment_mark, escape_attr, escape_text};

use crate::DocxFile;
use crate::edits::{CT_COMMENTS, REL_BASE, declare, dir_of, insert_before_last, wrap};

/// Ids of comments anchored in the body.
pub fn anchored_comments(doc: &Document) -> HashSet<i64> {
    fn walk(blocks: &[Block], out: &mut HashSet<i64>) {
        for b in blocks {
            match b {
                Block::Para(p) => out.extend(
                    p.children
                        .iter()
                        .filter_map(|c| comment_mark(c).map(|m| m.1)),
                ),
                Block::Table(t) => {
                    for c in t.rows.iter().flat_map(|r| &r.cells) {
                        walk(&c.blocks, out);
                    }
                }
                Block::Group { blocks, .. } => walk(blocks, out),
                Block::Raw(_) => {}
            }
        }
    }
    let mut out = HashSet::new();
    walk(&doc.body, &mut out);
    out
}

fn comment_xml(c: &Comment) -> String {
    let mut body = String::new();
    for (i, line) in c.text.split('\n').enumerate() {
        let mut t = Vec::new();
        escape_text(line, &mut t);
        let mark = if i == 0 {
            "<w:r><w:rPr><w:rStyle w:val=\"CommentReference\"/></w:rPr><w:annotationRef/></w:r>"
        } else {
            ""
        };
        body.push_str(&format!(
            "<w:p><w:pPr><w:pStyle w:val=\"CommentText\"/></w:pPr>{mark}<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>",
            String::from_utf8_lossy(&t)
        ));
    }
    format!(
        "<w:comment w:id=\"{}\" w:author=\"{}\" w:date=\"{}\" w:initials=\"{}\">{body}</w:comment>",
        c.id,
        escape_attr(&c.author),
        escape_attr(&c.date),
        escape_attr(&c.initials)
    )
}

/// Removes every `<prefix:local …>` element (self-closing or not; not nested in itself) whose
/// start tag satisfies `pred`, returning the removed elements.
pub(crate) fn remove_elements(
    xml: &mut String,
    local: &str,
    pred: impl Fn(&str) -> bool,
) -> Vec<String> {
    let needle = format!(":{local}");
    let mut removed = Vec::new();
    let mut from = 0;
    while let Some(i) = xml[from..].find(&needle).map(|i| i + from) {
        let after = xml.as_bytes().get(i + needle.len()).copied();
        let Some(lt) = xml[..i].rfind('<') else { break };
        let is_start =
            matches!(after, Some(b' ' | b'/' | b'>')) && !xml[lt + 1..i].contains(['/', ' ', '>']);
        if !is_start {
            from = i + needle.len();
            continue;
        }
        let Some(gt) = xml[i..].find('>').map(|g| i + g) else {
            break;
        };
        let tag = xml[lt..=gt].to_owned();
        let end = if tag.ends_with("/>") {
            gt + 1
        } else {
            let close = format!("</{}>", &xml[lt + 1..i + needle.len()]);
            xml[gt..]
                .find(&close)
                .map_or(xml.len(), |c| gt + c + close.len())
        };
        if pred(&tag) {
            removed.push(xml[lt..end].to_owned());
            xml.replace_range(lt..end, "");
            from = lt;
        } else {
            from = end;
        }
    }
    removed
}

/// Value of attribute `local` (any prefix) in a start tag.
fn attr(tag: &str, local: &str) -> Option<String> {
    wp_model::tag_attrs(tag.as_bytes())
        .into_iter()
        .find(|(n, _)| n.rsplit(':').next() == Some(local))
        .map(|(_, v)| v)
}

impl DocxFile {
    /// Adds a comment (not yet anchored; see `Editor::anchor_comment`) and returns its id.
    pub fn add_comment(&mut self, author: &str, initials: &str, date: &str, text: &str) -> i64 {
        let id = self
            .doc
            .comments
            .iter()
            .filter_map(|c| c.id.checked_add(1))
            .max()
            .unwrap_or(0)
            .max(0);
        self.ensure_style("CommentReference");
        self.ensure_style("CommentText");
        self.doc.comments.push(Comment {
            id,
            author: author.to_owned(),
            initials: initials.to_owned(),
            date: date.to_owned(),
            text: text.to_owned(),
        });
        self.edits.added_comments.push(id);
        id
    }

    /// Notes that comment `id` was deleted (its anchor removed through the editor).
    pub fn delete_comment(&mut self, id: i64) {
        if !self.edits.removed_comments.contains(&id) {
            self.edits.removed_comments.push(id);
        }
    }

    /// Comment part changes for saving: appends replaced parts to `out`, and new relationship
    /// and content-type entries to `e`.
    pub(crate) fn comment_parts(
        &mut self,
        e: &mut crate::PackageEdits,
        out: &mut Vec<(String, Vec<u8>)>,
    ) -> crate::Result<()> {
        let anchored = anchored_comments(&self.doc);
        let added: Vec<&Comment> = self
            .doc
            .comments
            .iter()
            .filter(|c| e.added_comments.contains(&c.id) && anchored.contains(&c.id))
            .collect();
        let removed: Vec<i64> = e
            .removed_comments
            .iter()
            .copied()
            .filter(|id| !anchored.contains(id) && !e.added_comments.contains(id))
            .collect();
        if added.is_empty() && removed.is_empty() {
            return Ok(());
        }
        let new_xml: String = added.iter().map(|c| comment_xml(c)).collect();
        let existing = e
            .comments_part
            .as_ref()
            .and_then(|p| self.package.read_part(p).ok().map(|b| (p.clone(), b)));
        let Some((part, bytes)) = existing else {
            if !added.is_empty() {
                let part = format!("{}comments.xml", dir_of(&self.main_part));
                e.content_overrides.push((part.clone(), CT_COMMENTS.into()));
                e.new_rels.push((
                    "rIdOxComments".into(),
                    format!("{REL_BASE}/comments"),
                    "comments.xml".into(),
                ));
                let xml = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n{}",
                    wrap("comments", &new_xml)
                );
                out.push((part, xml.into_bytes()));
            }
            return Ok(());
        };
        let mut xml = String::from_utf8_lossy(&bytes).into_owned();
        let gone = remove_elements(&mut xml, "comment", |tag| {
            attr(tag, "id")
                .and_then(|v| v.parse::<i64>().ok())
                .is_some_and(|id| removed.contains(&id))
        });
        if !new_xml.is_empty() {
            if xml.trim_end().ends_with("/>") && !xml.contains(":comments>") {
                // `<w:comments …/>`: open it up.
                let at = xml.rfind("/>").unwrap_or(xml.len());
                let name = xml[..at].rfind('<').map_or("w:comments".to_owned(), |lt| {
                    xml[lt + 1..]
                        .split([' ', '/', '>'])
                        .next()
                        .unwrap_or("w:comments")
                        .to_owned()
                });
                xml.replace_range(at.., &format!(">{new_xml}</{name}>"));
                declare(&mut xml, "comments");
            } else {
                insert_before_last(&mut xml, ":comments>", &new_xml);
            }
        }
        out.push((part, xml.into_bytes()));

        // Word's companion parts refer to removed comments by paragraph id (and durable id).
        let para_ids: Vec<String> = gone
            .iter()
            .flat_map(|c| {
                c.match_indices("paraId=\"")
                    .filter_map(|(i, m)| {
                        let v = &c[i + m.len()..];
                        v.find('"').map(|j| v[..j].to_owned())
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        if para_ids.is_empty() {
            return Ok(());
        }
        let mut durable: Vec<String> = Vec::new();
        let mut sides: Vec<(String, String)> = e
            .comment_side_parts
            .iter()
            .filter_map(|p| {
                Some((
                    p.clone(),
                    String::from_utf8_lossy(&self.package.read_part(p).ok()?).into_owned(),
                ))
            })
            .collect();
        // commentsIds first: it maps paragraph ids to the durable ids commentsExtensible uses.
        sides.sort_by_key(|(_, x)| !x.contains(":commentId "));
        for (part, mut x) in sides {
            let by_para = |tag: &str| attr(tag, "paraId").is_some_and(|v| para_ids.contains(&v));
            let mut changed = !remove_elements(&mut x, "commentEx", by_para).is_empty();
            for el in remove_elements(&mut x, "commentId", by_para) {
                durable.extend(attr(&el, "durableId"));
                changed = true;
            }
            changed |= !remove_elements(&mut x, "commentExtensible", |tag| {
                attr(tag, "durableId").is_some_and(|v| durable.contains(&v))
            })
            .is_empty();
            if changed {
                out.push((part, x.into_bytes()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_matching_elements() {
        let mut x = "<w15:commentsEx><w15:commentEx w15:paraId=\"A\" w15:done=\"0\"/><w15:commentEx w15:paraId=\"B\"/></w15:commentsEx>".to_owned();
        let gone = remove_elements(&mut x, "commentEx", |t| t.contains("\"A\""));
        assert_eq!(gone.len(), 1);
        assert_eq!(
            x,
            "<w15:commentsEx><w15:commentEx w15:paraId=\"B\"/></w15:commentsEx>"
        );
        let mut x = "<w:comments><w:comment w:id=\"1\"><w:p/></w:comment><w:comment w:id=\"2\"><w:p/></w:comment></w:comments>".to_owned();
        remove_elements(&mut x, "comment", |t| attr(t, "id").as_deref() == Some("1"));
        assert_eq!(
            x,
            "<w:comments><w:comment w:id=\"2\"><w:p/></w:comment></w:comments>"
        );
    }
}
