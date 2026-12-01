use std::{collections::HashMap, ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

pub const NONE: u32 = u32::MAX;

pub struct FileNode {
    pub size: u64,
    pub reference: u64,
    pub unaccounted: u64,
    pub logical: u64,
    pub modified: u64,
    pub accessed: u64,
    pub parent: u32,
    pub first_child: u32,
    pub next_sibling: u32,
    pub file_count: u32,
    pub name_offset: u32,
    pub name_len: u16,
    pub directory: bool,
    pub reparse: bool,
    pub hardlinked: bool,
}

pub struct Arena {
    pub nodes: Vec<FileNode>,
    names: Vec<u16>,
    pub root: PathBuf,
    links: HashMap<u32, u32>,
    groups: Vec<(u64, Vec<u32>)>,
}

impl Arena {
    pub fn new(root: PathBuf) -> Self {
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<_> = root.as_os_str().encode_wide().collect();
        let mut arena = Self {
            nodes: Vec::new(),
            names: Vec::new(),
            root,
            links: HashMap::new(),
            groups: Vec::new(),
        };
        arena.push(NONE, &name, true, false, 0);
        arena
    }

    pub fn push(
        &mut self,
        parent: u32,
        name: &[u16],
        directory: bool,
        reparse: bool,
        size: u64,
    ) -> u32 {
        let id = u32::try_from(self.nodes.len()).expect("Node limit");
        let name_offset = u32::try_from(self.names.len()).expect("Name pool limit");
        let name_len = u16::try_from(name.len()).expect("Name length");
        self.names.extend_from_slice(name);
        let next_sibling = if parent == NONE {
            NONE
        } else {
            std::mem::replace(&mut self.nodes[parent as usize].first_child, id)
        };
        self.nodes.push(FileNode {
            parent,
            first_child: NONE,
            next_sibling,
            name_offset,
            name_len,
            directory,
            reparse,
            hardlinked: false,
            size,
            unaccounted: 0,
            reference: 0,
            logical: size,
            modified: 0,
            accessed: 0,
            file_count: u32::from(!directory),
        });
        id
    }

    pub fn set_metadata(&mut self, id: u32, logical: u64, modified: u64, accessed: u64) {
        let node = &mut self.nodes[id as usize];
        node.logical = logical;
        node.modified = modified;
        node.accessed = accessed;
    }

    pub fn node(&self, id: u32) -> &FileNode {
        &self.nodes[id as usize]
    }

    pub fn children(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        let mut child = self.node(id).first_child;
        std::iter::from_fn(move || {
            if child == NONE {
                return None;
            }
            let current = child;
            child = self.node(current).next_sibling;
            Some(current)
        })
    }

    pub fn wide_name(&self, id: u32) -> &[u16] {
        let n = self.node(id);
        let start = n.name_offset as usize;
        &self.names[start..start + n.name_len as usize]
    }

    pub fn name(&self, id: u32) -> String {
        String::from_utf16_lossy(self.wide_name(id))
    }

    pub fn path(&self, mut id: u32) -> PathBuf {
        let mut components = Vec::new();
        while id != 0 {
            components.push(self.wide_name(id));
            id = self.node(id).parent;
        }
        let mut path = self.root.clone();
        for name in components.into_iter().rev() {
            path.push(OsString::from_wide(name));
        }
        path
    }

    pub fn register_link(&mut self, first: u32, id: u32) {
        let group = *self.links.entry(first).or_insert_with(|| {
            let group = self.groups.len() as u32;
            self.groups
                .push((self.nodes[first as usize].size, vec![first]));
            group
        });
        self.links.insert(id, group);
        self.nodes[first as usize].hardlinked = true;
        self.nodes[id as usize].hardlinked = true;
        self.groups[group as usize].1.push(id);
        self.nodes[id as usize].size = 0;
    }

    pub fn add_live_file(
        &mut self,
        parent: u32,
        name: &[u16],
        reference: u64,
        bytes: u64,
        logical: u64,
        modified: u64,
    ) -> u32 {
        let id = self.push(parent, name, false, false, 0);
        self.nodes[id as usize].reference = reference;
        let mut current = parent;
        while current != NONE {
            let folder = &mut self.nodes[current as usize];
            folder.file_count = folder.file_count.saturating_add(1);
            current = folder.parent;
        }
        self.update_allocation(id, bytes, logical, modified);
        id
    }

    pub fn tracks_hardlink(&self, id: u32) -> bool {
        self.links.contains_key(&id)
    }

    pub fn update_allocation(&mut self, id: u32, bytes: u64, logical: u64, modified: u64) -> bool {
        let node = self.node(id);
        if node.parent == NONE
            || node.directory
            || node.reparse
            || node.unaccounted != 0
            || self.links.contains_key(&id)
        {
            return false;
        }
        let previous = node.size;
        let node = &mut self.nodes[id as usize];
        node.size = bytes;
        node.logical = logical;
        node.modified = modified;
        let mut current = node.parent;
        let mut scratch = Vec::new();
        while current != NONE {
            let folder = &mut self.nodes[current as usize];
            folder.size = folder.size.saturating_sub(previous).saturating_add(bytes);
            let parent = folder.parent;
            self.sort_children(current, &mut scratch);
            current = parent;
        }
        true
    }

    fn sort_children(&mut self, parent: u32, scratch: &mut Vec<u32>) {
        scratch.clear();
        scratch.extend(self.children(parent));
        scratch.sort_unstable_by_key(|&id| (std::cmp::Reverse(self.node(id).size), id));
        let mut next = NONE;
        for &id in scratch.iter().rev() {
            self.nodes[id as usize].next_sibling = next;
            next = id;
        }
        self.nodes[parent as usize].first_child = next;
    }

    pub fn finalize(&mut self) {
        let mut scratch = Vec::new();
        for id in (0..self.nodes.len() as u32).rev() {
            let node = self.node(id);
            if node.parent != NONE {
                let (parent, size, count) = (node.parent, node.size, node.file_count);
                let parent = &mut self.nodes[parent as usize];
                parent.size = parent.size.saturating_add(size);
                parent.file_count = parent.file_count.saturating_add(count);
            }
            if self.node(id).first_child != NONE {
                self.sort_children(id, &mut scratch);
            }
        }
    }

    pub fn remove(&mut self, id: u32) -> Vec<u32> {
        let parent = self.node(id).parent;
        let size = self.node(id).size;
        let count = self.node(id).file_count;
        let mut removed = vec![id];
        let mut groups = Vec::new();
        let mut pos = 0;
        while pos < removed.len() {
            let current = removed[pos];
            removed.extend(self.children(current));
            if let Some(group) = self.links.remove(&current) {
                groups.push(group);
            }
            pos += 1;
        }

        let next = self.node(id).next_sibling;
        let mut previous = NONE;
        let mut current = self.node(parent).first_child;
        while current != id {
            previous = current;
            current = self.node(current).next_sibling;
        }
        if previous == NONE {
            self.nodes[parent as usize].first_child = next;
        } else {
            self.nodes[previous as usize].next_sibling = next;
        }

        let mut changed = Vec::new();
        let mut ancestor = parent;
        while ancestor != NONE {
            let node = &mut self.nodes[ancestor as usize];
            node.size = node.size.saturating_sub(size);
            node.file_count = node.file_count.saturating_sub(count);
            changed.push(ancestor);
            ancestor = node.parent;
        }
        groups.sort_unstable();
        groups.dedup();
        for group in groups {
            let (size, members) = &mut self.groups[group as usize];
            members.retain(|id| self.links.contains_key(id));
            let Some(&first) = members.first() else {
                continue;
            };
            if self.nodes[first as usize].size != 0 || *size == 0 {
                continue;
            }
            let amount = *size;
            let mut ancestor = first;
            while ancestor != NONE {
                let node = &mut self.nodes[ancestor as usize];
                node.size = node.size.saturating_add(amount);
                ancestor = node.parent;
                if ancestor != NONE {
                    changed.push(ancestor);
                }
            }
        }
        changed.sort_unstable();
        changed.dedup();
        let mut scratch = Vec::new();
        for id in changed {
            self.sort_children(id, &mut scratch);
        }
        for &id in &removed {
            self.nodes[id as usize].parent = NONE;
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_leaf_updates_folder_totals_without_double_counting() {
        let mut arena = Arena::new(r"D:\".into());
        let folder = arena.push(0, &[65], true, false, 0);
        arena.finalize();
        let file = arena.add_live_file(folder, &[66], 5, 8192, 5000, 1);
        assert_eq!(arena.node(0).file_count, 1);
        assert_eq!(arena.node(folder).size, 8192);
        arena.update_allocation(file, 4096, 3000, 2);
        assert_eq!(arena.node(0).size, 4096);
        arena.remove(file);
        assert_eq!((arena.node(0).size, arena.node(0).file_count), (0, 0));
    }
}
