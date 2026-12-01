use crate::engine::arena::{Arena, NONE};
use std::{
    fs::File,
    io::{self, BufWriter, Write},
    path::Path,
};

fn json_string(out: &mut impl Write, value: &str) -> io::Result<()> {
    out.write_all(b"\"")?;
    let mut buffer = [0; 4];
    for c in value.chars() {
        match c {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(b"\\\\")?,
            c if c.is_control() || c == '<' => write!(out, "\\u{:04x}", c as u32)?,
            c => out.write_all(c.encode_utf8(&mut buffer).as_bytes())?,
        }
    }
    out.write_all(b"\"")
}

fn json(arena: &Arena, out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"{\"schema\":1,\"root\":")?;
    json_string(out, &arena.root.to_string_lossy())?;
    out.write_all(b",\"entries\":[")?;
    for (id, node) in arena
        .nodes
        .iter()
        .enumerate()
        .filter(|(id, node)| *id == 0 || node.parent != NONE)
    {
        if id != 0 {
            out.write_all(b",")?;
        }
        write!(
            out,
            "[{id},{}",
            if id == 0 { -1 } else { i64::from(node.parent) }
        )?;
        out.write_all(b",")?;
        json_string(out, &arena.name(id as u32))?;
        write!(out, ",{},{}]", node.size, node.directory)?;
    }
    out.write_all(b"]}")
}

pub fn save(arena: &Arena, path: &Path, format: &str) -> io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    match format {
        "json" => json(arena, &mut out)?,
        "csv" => {
            writeln!(out, "id,parent_id,name,allocated_bytes,directory")?;
            for (id, node) in arena
                .nodes
                .iter()
                .enumerate()
                .filter(|(id, node)| *id == 0 || node.parent != NONE)
            {
                let name = arena.name(id as u32);
                let safe = if name.trim_start().starts_with(['=', '+', '-', '@']) {
                    "'"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "{},{},\"{}{}\",{},{}",
                    id,
                    if id == 0 { -1 } else { i64::from(node.parent) },
                    safe,
                    name.replace('"', "\"\""),
                    node.size,
                    node.directory
                )?;
            }
        }
        _ => {
            let (head, script) = include_str!("report.html")
                .split_once("<!-- DATA -->")
                .unwrap();
            out.write_all(head.as_bytes())?;
            json(arena, &mut out)?;
            out.write_all(script.as_bytes())?;
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_data_cannot_close_its_html_script() {
        let mut arena = Arena::new(r"C:\work".into());
        let name: Vec<_> = "</script>\".txt".encode_utf16().collect();
        arena.push(0, &name, false, false, 4096);
        arena.finalize();
        let mut output = Vec::new();
        json(&arena, &mut output).unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains(r#"\u003c/script>\".txt"#));
        assert!(!text.contains("</script>"));
        assert!(text.ends_with(r#",4096,false]]}"#));
    }
}
