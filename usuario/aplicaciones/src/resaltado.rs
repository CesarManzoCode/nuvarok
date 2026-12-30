//! El resaltado de sintaxis del editor: qué es cada carácter de un renglón, por
//! lenguaje. Los lenguajes de fábrica se completan o cambian en
//! `[lenguaje.NOMBRE]`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Normal,
    Palabra,
    Tipo,
    Cadena,
    Numero,
    Comentario,
    Funcion,
    Titulo,
    Simbolo,
}

/// Lo que un renglón deja abierto para el siguiente.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Abierto {
    #[default]
    Nada,
    Bloque,
    /// Un bloque de código de Markdown.
    Codigo,
}

#[derive(Clone, Debug, Default)]
pub struct Lenguaje {
    pub nombre: String,
    pub extensiones: Vec<String>,
    pub nombres: Vec<String>,
    /// Lo que abre un comentario hasta el fin del renglón; vacío = no hay.
    pub comentario: String,
    /// Lo que abre y lo que cierra un comentario de varios renglones.
    pub bloque: (String, String),
    pub cadenas: String,
    pub palabras: Vec<String>,
    pub tipos: Vec<String>,
    /// Los renglones `[…]` son títulos y lo de antes de `=` es una clave.
    pub secciones: bool,
    pub markdown: bool,
    /// `#` solo abre un comentario suelto (seguido de espacio o al final).
    pub suelto: bool,
    /// `'` es un carácter suelto, no una cadena (las vidas de Rust).
    pub caracteres: bool,
    /// Un nombre con mayúscula es un tipo.
    pub mayusculas: bool,
}

/// `a,b,c` en su lista.
pub fn lista(s: &str) -> Vec<String> {
    s.split(',').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect()
}

fn lenguaje(
    nombre: &str,
    extensiones: &str,
    nombres: &str,
    comentario: &str,
    bloque: (&str, &str),
    cadenas: &str,
    palabras: &str,
    tipos: &str,
) -> Lenguaje {
    Lenguaje {
        nombre: nombre.to_string(),
        extensiones: lista(extensiones),
        nombres: lista(nombres),
        comentario: comentario.to_string(),
        bloque: (bloque.0.to_string(), bloque.1.to_string()),
        cadenas: cadenas.to_string(),
        palabras: lista(palabras),
        tipos: lista(tipos),
        ..Lenguaje::default()
    }
}

/// Los de fábrica.
pub fn de_fabrica() -> Vec<Lenguaje> {
    let c = ("/*", "*/");
    let sin = ("", "");
    let mut v = alloc::vec![
        lenguaje("nuvarok", "txt", "", "#", sin, "", "si,no,nada,automatico,automatica", ""),
        lenguaje(
            "rust", "rs", "", "//", c, "\"'",
            "as,async,await,break,const,continue,crate,dyn,else,enum,extern,false,fn,for,if,impl,in,let,loop,match,mod,move,mut,pub,ref,return,self,Self,static,struct,super,trait,true,type,unsafe,use,where,while",
            "bool,char,str,u8,u16,u32,u64,u128,usize,i8,i16,i32,i64,i128,isize,f32,f64",
        ),
        lenguaje(
            "c", "c,h", "", "//", c, "\"'",
            "break,case,const,continue,default,do,else,enum,extern,for,goto,if,inline,return,sizeof,static,struct,switch,typedef,union,volatile,while,define,include,ifdef,ifndef,endif",
            "void,char,short,int,long,float,double,signed,unsigned,bool,size_t,uint8_t,uint16_t,uint32_t,uint64_t,int8_t,int16_t,int32_t,int64_t",
        ),
        lenguaje(
            "python", "py", "", "#", ("\"\"\"", "\"\"\""), "\"'",
            "and,as,assert,async,await,break,class,continue,def,del,elif,else,except,False,finally,for,from,global,if,import,in,is,lambda,None,nonlocal,not,or,pass,raise,return,True,try,while,with,yield",
            "int,float,str,bool,list,dict,set,tuple,bytes",
        ),
        lenguaje(
            "shell", "sh,bash,zsh", ".bashrc,.profile,.zshrc,PKGBUILD", "#", sin, "\"'",
            "if,then,else,elif,fi,for,while,until,do,done,case,esac,in,function,return,local,export,set,unset,exit,echo,cd,source",
            "",
        ),
        lenguaje("json", "json", "", "", sin, "\"", "true,false,null", ""),
        lenguaje("toml", "toml", "Cargo.lock", "#", sin, "\"'", "true,false", ""),
        lenguaje("markdown", "md,markdown", "", "", sin, "", "", ""),
    ];
    for l in &mut v {
        match l.nombre.as_str() {
            "nuvarok" => (l.secciones, l.suelto) = (true, true),
            "toml" => l.secciones = true,
            "rust" => (l.caracteres, l.mayusculas) = (true, true),
            "shell" => l.suelto = true,
            "markdown" => l.markdown = true,
            _ => {}
        }
    }
    v
}

/// El que toca a un archivo por su nombre; los escritos por la persona van
/// antes en `lenguajes`.
pub fn de<'a>(lenguajes: &'a [Lenguaje], ruta: &str) -> Option<&'a Lenguaje> {
    let nombre = ruta.rsplit('/').next().unwrap_or(ruta);
    let extension = nombre.rsplit_once('.').map_or("", |x| x.1);
    lenguajes
        .iter()
        .find(|l| l.nombres.iter().any(|n| n == nombre))
        .or_else(|| lenguajes.iter().find(|l| !extension.is_empty() && l.extensiones.iter().any(|e| e.eq_ignore_ascii_case(extension))))
}

fn empieza(c: &[char], i: usize, s: &str) -> bool {
    !s.is_empty() && s.chars().enumerate().all(|(k, x)| c.get(i + k) == Some(&x))
}

/// La clase de cada carácter del renglón y lo que queda abierto.
pub fn renglon(l: &Lenguaje, texto: &str, mut abierto: Abierto) -> (Vec<Clase>, Abierto) {
    let c: Vec<char> = texto.chars().collect();
    let n = c.len();
    let mut v = alloc::vec![Clase::Normal; n];
    if l.markdown {
        return markdown(&c, v, abierto);
    }
    let (abre, cierra) = (l.bloque.0.as_str(), l.bloque.1.as_str());
    let de_bloque = if abre == cierra { Clase::Cadena } else { Clase::Comentario };
    let primero = c.iter().position(|x| !x.is_whitespace()).unwrap_or(n);
    if l.secciones && abierto == Abierto::Nada && c.get(primero) == Some(&'[') {
        let fin = c.iter().position(|&x| x == ']').map_or(n, |p| p + 1);
        v[primero..fin].fill(Clase::Titulo);
    }
    let igual = if l.secciones { c.iter().position(|&x| x == '=') } else { None };
    let mut i = 0;
    while i < n {
        if abierto == Abierto::Bloque {
            if empieza(&c, i, cierra) {
                let fin = (i + cierra.chars().count()).min(n);
                v[i..fin].fill(de_bloque);
                (i, abierto) = (fin, Abierto::Nada);
            } else {
                v[i] = de_bloque;
                i += 1;
            }
            continue;
        }
        let x = c[i];
        if empieza(&c, i, abre) {
            let fin = (i + abre.chars().count()).min(n);
            v[i..fin].fill(de_bloque);
            (i, abierto) = (fin, Abierto::Bloque);
        } else if empieza(&c, i, &l.comentario)
            && (!l.suelto || (i == 0 || c[i - 1].is_whitespace()) && c.get(i + 1).is_none_or(|y| y.is_whitespace() || *y == '!'))
        {
            v[i..].fill(Clase::Comentario);
            break;
        } else if l.cadenas.contains(x) {
            // Un carácter de Rust cierra enseguida; si no, es una vida.
            if l.caracteres && x == '\'' && !(c.get(i + 2) == Some(&'\'') || c.get(i + 1) == Some(&'\\')) {
                i += 1;
                continue;
            }
            let mut k = i + 1;
            while k < n && c[k] != x {
                k += if c[k] == '\\' { 2 } else { 1 };
            }
            let fin = (k + 1).min(n);
            v[i..fin].fill(Clase::Cadena);
            i = fin;
        } else if x.is_alphanumeric() || x == '_' {
            let mut k = i;
            while k < n && (c[k].is_alphanumeric() || c[k] == '_' || c[k] == '.' && x.is_ascii_digit()) {
                k += 1;
            }
            let palabra: String = c[i..k].iter().collect();
            let clase = if x.is_ascii_digit() {
                Clase::Numero
            } else if l.palabras.contains(&palabra) {
                Clase::Palabra
            } else if l.tipos.contains(&palabra) || l.mayusculas && x.is_uppercase() {
                Clase::Tipo
            } else if igual.is_some_and(|p| k <= p) {
                Clase::Funcion
            } else if c.get(k) == Some(&'(') || c.get(k) == Some(&'!') && c.get(k + 1) != Some(&'=') {
                Clase::Funcion
            } else {
                Clase::Normal
            };
            if v[i] != Clase::Titulo {
                v[i..k].fill(clase);
            }
            i = k;
        } else {
            if v[i] != Clase::Titulo && !x.is_whitespace() {
                v[i] = Clase::Simbolo;
            }
            i += 1;
        }
    }
    (v, abierto)
}

fn markdown(c: &[char], mut v: Vec<Clase>, abierto: Abierto) -> (Vec<Clase>, Abierto) {
    let n = c.len();
    let primero = c.iter().position(|x| !x.is_whitespace()).unwrap_or(n);
    if empieza(c, primero, "```") {
        v.fill(Clase::Comentario);
        return (v, if abierto == Abierto::Codigo { Abierto::Nada } else { Abierto::Codigo });
    }
    if abierto == Abierto::Codigo {
        v.fill(Clase::Cadena);
        return (v, abierto);
    }
    match c.get(primero) {
        Some('#') => v.fill(Clase::Titulo),
        Some('>') => v.fill(Clase::Comentario),
        _ => {
            if matches!(c.get(primero), Some('-' | '*' | '+')) && c.get(primero + 1) == Some(&' ') {
                v[primero] = Clase::Palabra;
            }
            let mut i = primero;
            while i < n {
                let (cierre, clase) = match c[i] {
                    '`' => ('`', Clase::Cadena),
                    '[' => (']', Clase::Funcion),
                    '*' if c.get(i + 1) == Some(&'*') => ('*', Clase::Tipo),
                    _ => {
                        i += 1;
                        continue;
                    }
                };
                let salto = if clase == Clase::Tipo { 2 } else { 1 };
                match c.get(i + salto..).and_then(|r| r.iter().position(|&x| x == cierre)) {
                    Some(p) => {
                        let fin = (i + salto + p + salto).min(n);
                        v[i..fin].fill(clase);
                        i = fin;
                    }
                    None => i += 1,
                }
            }
        }
    }
    (v, abierto)
}
