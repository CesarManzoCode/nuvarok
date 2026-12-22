//! Permisos en octal (`755`) o en letras (`u+x`, `go-w`, `a=r`).

use alloc::format;
use alloc::string::String;

pub fn aplicar(modo: &str, actuales: u16, directorio: bool) -> Result<u16, String> {
    let mal = || format!("«{}» no es un modo: va en octal (755) o como u+x, go-w, a=rw", modo);
    if !modo.is_empty() && modo.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return u16::from_str_radix(modo, 8).ok().filter(|m| *m <= 0o7777).ok_or_else(mal);
    }
    let mut m = actuales & 0o7777;
    for clausula in modo.split(',') {
        let donde = clausula.find(['+', '-', '=']).ok_or_else(mal)?;
        let (quien, resto) = clausula.split_at(donde);
        let mut mascara = 0;
        for q in quien.chars() {
            mascara |= match q {
                'u' => 0o4700,
                'g' => 0o2070,
                'o' => 0o1007,
                'a' => 0o7777,
                _ => return Err(mal()),
            };
        }
        if quien.is_empty() {
            mascara = 0o7777;
        }
        let mut resto = resto.chars();
        let op = resto.next().ok_or_else(mal)?;
        let mut bits = 0;
        for p in resto {
            bits |= match p {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                'X' if directorio || actuales & 0o111 != 0 => 0o111,
                'X' => 0,
                's' => 0o6000,
                't' => 0o1000,
                _ => return Err(mal()),
            };
        }
        match op {
            '+' => m |= bits & mascara,
            '-' => m &= !(bits & mascara),
            _ => m = m & !mascara | bits & mascara,
        }
    }
    Ok(m)
}

/// `rwxr-xr-x`, con `s` y `t`.
pub fn texto(permisos: u16) -> String {
    let mut s = String::new();
    for (desde, especial, marca) in [(6, 0o4000, 's'), (3, 0o2000, 's'), (0, 0o1000, 't')] {
        let b = permisos >> desde;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(match (b & 1 != 0, permisos & especial != 0) {
            (true, true) => marca,
            (false, true) => marca.to_ascii_uppercase(),
            (true, false) => 'x',
            _ => '-',
        });
    }
    s
}
