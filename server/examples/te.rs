use std::str::Chars;

use anyhow::Result;
fn str_char_te() -> Result<()> {
    let str1 = "main 天!";

    let chars_m = str1.char_indices();
    for (idx, ch) in chars_m {
        println!("idx: {}, ch: {}", idx, ch);
    }

    let str_chars: Vec<char> = str1.chars().collect(); // 先收集为Vec<Char>, 耗一点内存，但是后续操作更快
    // str.chars().nth(3)   获取第三个字符，但是复杂度是o(n)
    println!("bytes_len: {}", str1.len());
    println!("char_len: {}", str_chars.len());
    // 单个字符的utf8长度
    let ch = str_chars.get(5).unwrap();
    println!("'天' utf8len: {}", ch.len_utf8());
    Ok(())
}

fn main() -> Result<()> {
    str_char_te()?;
    Ok(())
}
