//! Массив чанка страницами по секции 16x16x16 с копированием при записи.
//!
//! Правка блока в живом мире копирует чанк, пока его прежний вид держат рассылка и сохранение.
//! Страницы делают такую копию дешевой: переписывается только задетая секция. Одинаковые по всей
//! секции значения (воздух, полный небесный свет) занимают одну общую страницу. Такие страницы
//! помечены, и читающие всю секцию обходят их за один шаг.

use std::ops::{Index, IndexMut};
use std::sync::Arc;

pub const PAGE: usize = 4096;

#[derive(Clone)]
pub struct Paged<T> {
    pages: Vec<Arc<[T; PAGE]>>,
    /// Значение страницы, про которую известно, что она вся из него.
    uniform: Vec<Option<T>>,
}

impl<T: Copy + PartialEq> Paged<T> {
    /// `pages` страниц из одного значения.
    pub fn filled(pages: usize, value: T) -> Self {
        Self {
            // одна страница на всех, копии расходятся только при записи
            pages: std::iter::repeat_n(Arc::new([value; PAGE]), pages).collect(),
            uniform: vec![Some(value); pages],
        }
    }

    /// Длина кратна [`PAGE`].
    pub fn from_slice(values: &[T]) -> Self {
        let (chunks, rest) = values.as_chunks::<PAGE>();
        assert!(rest.is_empty(), "длина не кратна странице");
        let mut out = Self {
            pages: Vec::with_capacity(chunks.len()),
            uniform: Vec::with_capacity(chunks.len()),
        };
        for chunk in chunks {
            let first = chunk[0];
            if chunk.iter().any(|&v| v != first) {
                out.pages.push(Arc::new(*chunk));
                out.uniform.push(None);
            } else {
                let page = out.shared(first);
                out.pages.push(page);
                out.uniform.push(Some(first));
            }
        }
        out
    }

    /// Страница из одного значения, по возможности уже имеющаяся в массиве.
    fn shared(&self, value: T) -> Arc<[T; PAGE]> {
        match self.uniform.iter().position(|&u| u == Some(value)) {
            Some(at) => self.pages[at].clone(),
            None => Arc::new([value; PAGE]),
        }
    }

    /// Значение страницы, если она заведомо вся из него; `None` не значит, что значения разные.
    #[inline]
    pub fn uniform(&self, index: usize) -> Option<T> {
        self.uniform[index]
    }

    /// Заполняет страницу одним значением без прохода по ней.
    pub fn fill_page(&mut self, index: usize, value: T) {
        self.pages[index] = self.shared(value);
        self.uniform[index] = Some(value);
    }

    pub fn len(&self) -> usize {
        self.pages.len() * PAGE
    }

    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    pub fn get(&self, at: usize) -> Option<&T> {
        self.pages.get(at / PAGE).map(|page| &page[at % PAGE])
    }

    pub fn page(&self, index: usize) -> &[T; PAGE] {
        &self.pages[index]
    }

    /// Страница на запись: общая с кем-то копируется.
    pub fn page_mut(&mut self, index: usize) -> &mut [T; PAGE] {
        self.uniform[index] = None;
        Arc::make_mut(&mut self.pages[index])
    }

    pub fn pages(&self) -> impl DoubleEndedIterator<Item = &[T; PAGE]> + ExactSizeIterator {
        self.pages.iter().map(|page| &**page)
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.pages.iter().flat_map(|page| page.iter())
    }

    pub fn to_vec(&self) -> Vec<T> {
        self.iter().copied().collect()
    }

    /// Совпадает ли страница с той же страницей другого массива.
    pub fn same_page(&self, other: &Self, index: usize) -> bool {
        Arc::ptr_eq(&self.pages[index], &other.pages[index])
            || self.pages[index] == other.pages[index]
    }
}

impl<T: Copy + PartialEq> Index<usize> for Paged<T> {
    type Output = T;

    #[inline]
    fn index(&self, at: usize) -> &T {
        &self.pages[at / PAGE][at % PAGE]
    }
}

impl<T: Copy + PartialEq> IndexMut<usize> for Paged<T> {
    #[inline]
    fn index_mut(&mut self, at: usize) -> &mut T {
        &mut self.page_mut(at / PAGE)[at % PAGE]
    }
}

impl<T: Copy + PartialEq> PartialEq for Paged<T> {
    fn eq(&self, other: &Self) -> bool {
        self.pages.len() == other.pages.len()
            && (0..self.pages.len()).all(|i| self.same_page(other, i))
    }
}

impl<T: Copy + PartialEq + Eq> Eq for Paged<T> {}

impl<T> std::fmt::Debug for Paged<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Paged({} страниц)", self.pages.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_copy_only_their_page() {
        let mut values = vec![0u16; 3 * PAGE];
        values[PAGE + 5] = 7;
        let original = Paged::from_slice(&values);
        let mut copy = original.clone();
        copy[2 * PAGE + 1] = 9;
        assert_eq!((original[2 * PAGE + 1], copy[2 * PAGE + 1]), (0, 9));
        // пустые страницы общие, пока в них не пишут
        assert!(Arc::ptr_eq(&original.pages[0], &original.pages[2]));
        assert!(Arc::ptr_eq(&original.pages[0], &copy.pages[0]));
        assert!(original.same_page(&copy, 1) && !original.same_page(&copy, 2));
        assert_eq!(copy[PAGE + 5], 7);
        assert!(original != copy);
        copy[2 * PAGE + 1] = 0;
        assert!(original == copy);
        assert_eq!(
            (original.uniform(0), original.uniform(1), copy.uniform(2)),
            (Some(0), None, None)
        );
        copy.fill_page(1, 3);
        assert_eq!(
            (copy[PAGE + 5], copy.uniform(1), original[PAGE + 5]),
            (3, Some(3), 7)
        );
    }
}
