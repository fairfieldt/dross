//! What has been read: which posts, when, and how many comments they had then (2.6).
//!
//! This is the whole of what Rag remembers between runs about reading, and it is a small
//! map of fullnames. It answers the two questions the views ask — is this post read, and
//! how many comments are new since — and holds the bound on how many posts that costs.
//! Time is always passed in: nothing here reads a clock.

use crate::api;
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    vec::Vec,
};
use serde_json::{Value, json};

/// A post, as it was when it was last read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadPost {
    /// When it was read, in seconds since 1970.
    pub at: i64,
    /// How many comments it had then. What it has now, less this, is what's new.
    pub comments: u64,
}

/// What is kept, and what is dropped to stay inside it (2.6).
pub const MAX_POSTS: usize = 5000;

/// What has been read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Read {
    posts: BTreeMap<String, ReadPost>,
    /// Whether what's here is worth writing down again.
    changed: bool,
}

impl Read {
    /// What was written down before, as it comes out of `read.json`. A file that doesn't
    /// parse is ignored and replaced at the next save (2.6); a post in a file that does
    /// parse, under a name that isn't one or with a mark that isn't a pair of numbers,
    /// is left out on its own, since it says nothing about anything.
    pub fn load(text: &str) -> Self {
        let read = api::parse(text.as_bytes())
            .ok()
            .and_then(|value| value.get("posts").and_then(Value::as_object).cloned())
            .into_iter()
            .flat_map(|posts| posts.into_iter())
            .filter_map(|(id, mark)| {
                let mark = mark.as_array()?;
                let id = api::named_id(&id, "t3_")?;
                // A mark is the pair of numbers 2.6 describes, and nothing else.
                Some((
                    id.to_string(),
                    ReadPost {
                        at: api::seconds_of(mark.first()?)?,
                        comments: api::count_of(mark.get(1)?)?,
                    },
                ))
            });
        // Everything that can be read, and then the bound: which of them are the oldest
        // is only known once they all are.
        let mut read = Self {
            posts: read.collect(),
            changed: false,
        };
        read.trim();
        read
    }

    /// What to write to `read.json`. Whole, every time: the file is small, and part of a
    /// file is no use to anyone.
    pub fn save(&self) -> String {
        let posts = self
            .posts
            .iter()
            .map(|(id, mark)| (id.clone(), json!([mark.at, mark.comments])));
        json!({ "posts": Value::Object(posts.collect()) }).to_string()
    }

    /// Whether this post has been read. An unread post is what a row is bold for (1.5).
    pub fn is_read(&self, id: &str) -> bool {
        self.posts.contains_key(id)
    }

    /// When it was read, and how many comments it had then.
    pub fn mark(&self, id: &str) -> Option<ReadPost> {
        self.posts.get(id).copied()
    }

    /// How many comments are new since it was read, which a post's detail line says as
    /// `N new` (1.5). A post that has never been read has no new comments: all of them
    /// are new, which is a different thing to say, and a row that says it would be
    /// shouting about every post there is.
    pub fn unread(&self, post: &api::Post) -> Option<u64> {
        let mark = self.mark(&post.id)?;
        post.comments
            .checked_sub(mark.comments)
            .filter(|new| *new > 0)
    }

    /// Whether this comment is newer than the last time its thread was read, which is
    /// what a comment's `new` tag is for (1.6, 2.6).
    pub fn is_new_comment(&self, post: &str, made: i64) -> bool {
        self.mark(post).is_some_and(|mark| made > mark.at)
    }

    /// That a thread was opened (2.6). The count is the one the post was shown with, not
    /// necessarily the one that came with the thread: what's new is measured from what
    /// was read, and the window builds the thread with the old values before it says
    /// this.
    pub fn opened(&mut self, id: &str, at: i64, comments: u64) {
        self.put(id.to_string(), ReadPost { at, comments });
    }

    /// That a post was read to now, with what it has now (1.9: Mark read).
    pub fn mark_read(&mut self, post: &api::Post, at: i64) {
        self.put(
            post.id.clone(),
            ReadPost {
                at,
                comments: post.comments,
            },
        );
    }

    /// That a post was said to be unread again (1.9: Mark unread). Its `N new` goes with
    /// it, since there is nothing left to count from.
    pub fn mark_unread(&mut self, id: &str) {
        self.posts.remove(id).is_some().then(|| self.changed = true);
    }

    /// Every one of these that isn't read, marked read (1.9: Mark all read). How many
    /// that was, because the window says so in the status line.
    pub fn mark_all_read(&mut self, posts: &[api::Post], at: i64) -> usize {
        let new = posts.iter().filter(|post| !self.is_read(&post.id)).count();
        for post in posts {
            self.posts.insert(
                post.id.clone(),
                ReadPost {
                    at,
                    comments: post.comments,
                },
            );
        }
        self.trim();
        self.changed = true;
        new
    }

    /// Whether there's anything to write down. Saving is at most every ten seconds while
    /// this is true, and on the way out (2.6), which is the window's business.
    pub fn changed(&self) -> bool {
        self.changed
    }

    /// That it was written.
    pub fn saved(&mut self) {
        self.changed = false;
    }

    /// How many posts are kept, which is what the bound is measured against.
    pub fn len(&self) -> usize {
        self.posts.len()
    }

    /// Whether nothing has been read yet.
    pub fn is_empty(&self) -> bool {
        self.posts.is_empty()
    }

    /// Which posts are kept, oldest read first. For a test, and for nothing else: the
    /// order is the bound's, not anything a person sees.
    pub(crate) fn oldest(&self) -> Vec<(i64, String)> {
        let mut by = self
            .posts
            .iter()
            .map(|(id, mark)| (mark.at, id.clone()))
            .collect::<Vec<_>>();
        by.sort_unstable();
        by
    }

    fn put(&mut self, id: String, mark: ReadPost) {
        self.posts.insert(id, mark);
        self.trim();
        self.changed = true;
    }

    /// The bound (2.6): at most [`MAX_POSTS`] posts, past which the oldest read goes.
    /// The oldest is the least likely to be opened again, and the one whose `N new`
    /// would be the least true in any case.
    fn trim(&mut self) {
        if self.posts.len() <= MAX_POSTS {
            return;
        }
        let drop = self.posts.len() - MAX_POSTS;
        for (_, id) in self.oldest().into_iter().take(drop) {
            self.posts.remove(&id);
        }
    }
}
