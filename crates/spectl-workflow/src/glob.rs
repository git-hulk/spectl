use std::collections::HashSet;

pub(crate) fn path_matches_any(rel_path: &str, patterns: &[String]) -> bool {
    let norm_path = normalize_rel_path(rel_path);
    if norm_path.is_empty() {
        return false;
    }
    patterns
        .iter()
        .any(|pat| path_matches_pattern(&norm_path, pat))
}

pub(crate) fn patterns_can_overlap(pat_a: &str, pat_b: &str) -> bool {
    let forms_a = expand_pattern_forms(pat_a);
    let forms_b = expand_pattern_forms(pat_b);

    for fa in &forms_a {
        let segs_a: Vec<&str> = fa.iter().map(String::as_str).collect();
        for fb in &forms_b {
            let segs_b: Vec<&str> = fb.iter().map(String::as_str).collect();
            let mut visited = HashSet::new();
            if segment_lists_overlap(&segs_a, &segs_b, (0, 0), &mut visited) {
                return true;
            }
        }
    }

    false
}

fn normalize_rel_path(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    let trimmed = replaced.trim_start_matches("./").trim_matches('/');
    trimmed.to_string()
}

fn has_glob_meta(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

fn path_matches_pattern(norm_path: &str, raw_pattern: &str) -> bool {
    let norm_pat = normalize_rel_path(raw_pattern);
    if norm_pat.is_empty() {
        return false;
    }
    if !has_glob_meta(&norm_pat) {
        return norm_path == norm_pat
            || norm_path
                .strip_prefix(&norm_pat)
                .is_some_and(|rest| rest.starts_with('/'));
    }

    let path_segs: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
    let pat_segs = split_collapsed_segments(&norm_pat);
    let pat_refs: Vec<&str> = pat_segs.iter().map(String::as_str).collect();
    let mut memo = HashSet::new();
    match_path_segments(&path_segs, &pat_refs, (0, 0), &mut memo)
}

fn split_collapsed_segments(norm_pat: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for seg in norm_pat.split('/').filter(|s| !s.is_empty()) {
        if seg == "**" && out.last().is_some_and(|prev| prev == "**") {
            continue;
        }
        out.push(seg.to_string());
    }
    out
}

fn expand_pattern_forms(raw_pattern: &str) -> Vec<Vec<String>> {
    let norm_pat = normalize_rel_path(raw_pattern);
    if norm_pat.is_empty() {
        return Vec::new();
    }
    let segs = split_collapsed_segments(&norm_pat);
    if !has_glob_meta(&norm_pat) {
        let mut subtree = segs.clone();
        subtree.push("**".to_string());
        vec![segs, subtree]
    } else {
        vec![segs]
    }
}

fn match_path_segments(
    path: &[&str],
    pat: &[&str],
    pos: (usize, usize),
    failed: &mut HashSet<(usize, usize)>,
) -> bool {
    let (pi, gi) = pos;
    if pi == path.len() && gi == pat.len() {
        return true;
    }
    if failed.contains(&pos) {
        return false;
    }

    if gi < pat.len() && pat[gi] == "**" {
        if match_path_segments(path, pat, (pi, gi + 1), failed) {
            return true;
        }
        if pi < path.len() && match_path_segments(path, pat, (pi + 1, gi), failed) {
            return true;
        }
    } else if pi < path.len()
        && gi < pat.len()
        && match_single_segment(path[pi].as_bytes(), pat[gi].as_bytes())
        && match_path_segments(path, pat, (pi + 1, gi + 1), failed)
    {
        return true;
    }

    failed.insert(pos);
    false
}

fn match_single_segment(text: &[u8], pat: &[u8]) -> bool {
    let (mut ti, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == text[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn segment_lists_overlap(
    la: &[&str],
    lb: &[&str],
    pos: (usize, usize),
    visited: &mut HashSet<(usize, usize)>,
) -> bool {
    let (pa, pb) = pos;
    if pa == la.len() && pb == lb.len() {
        return true;
    }
    if !visited.insert(pos) {
        return false;
    }

    if pa < la.len() && la[pa] == "**" {
        if segment_lists_overlap(la, lb, (pa + 1, pb), visited) {
            return true;
        }
        if pb < lb.len() && segment_lists_overlap(la, lb, (pa, pb + 1), visited) {
            return true;
        }
        return false;
    }
    if pb < lb.len() && lb[pb] == "**" {
        if segment_lists_overlap(la, lb, (pa, pb + 1), visited) {
            return true;
        }
        if pa < la.len() && segment_lists_overlap(la, lb, (pa + 1, pb), visited) {
            return true;
        }
        return false;
    }

    pa < la.len()
        && pb < lb.len()
        && segment_patterns_overlap(la[pa].as_bytes(), lb[pb].as_bytes())
        && segment_lists_overlap(la, lb, (pa + 1, pb + 1), visited)
}

fn segment_patterns_overlap(sa: &[u8], sb: &[u8]) -> bool {
    let mut visited = HashSet::new();
    segment_nfa_intersect(sa, sb, (0, 0, false), &mut visited)
}

fn segment_nfa_intersect(
    sa: &[u8],
    sb: &[u8],
    state: (usize, usize, bool),
    visited: &mut HashSet<(usize, usize, bool)>,
) -> bool {
    let (ia, ib, non_empty) = state;
    if ia == sa.len() && ib == sb.len() {
        return non_empty;
    }
    if !visited.insert(state) {
        return false;
    }

    if ia < sa.len() && sa[ia] == b'*' {
        if segment_nfa_intersect(sa, sb, (ia + 1, ib, non_empty), visited) {
            return true;
        }
        if segment_nfa_intersect(sa, sb, (ia, ib, true), visited) {
            return true;
        }
        if ib < sb.len() {
            let next_ib = if sb[ib] == b'*' { ib } else { ib + 1 };
            if segment_nfa_intersect(sa, sb, (ia, next_ib, true), visited) {
                return true;
            }
        }
        return false;
    }

    if ib < sb.len() && sb[ib] == b'*' {
        if segment_nfa_intersect(sa, sb, (ia, ib + 1, non_empty), visited) {
            return true;
        }
        if segment_nfa_intersect(sa, sb, (ia, ib, true), visited) {
            return true;
        }
        if ia < sa.len() && segment_nfa_intersect(sa, sb, (ia + 1, ib, true), visited) {
            return true;
        }
        return false;
    }

    ia < sa.len()
        && ib < sb.len()
        && (sa[ia] == b'?' || sb[ib] == b'?' || sa[ia] == sb[ib])
        && segment_nfa_intersect(sa, sb, (ia + 1, ib + 1, true), visited)
}
