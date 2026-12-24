//! Comprobaciones que no tocan la gráfica: la lectura de la imagen real y el
//! intérprete contra registros de mentira.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::fmt::Write;

use crate::interfaz::{Bloque, Falla, R, Registros};

use super::instruccion::{Condicion, FIN_DE_CASOS, Instruccion, Lector};
use super::{Atom, Imagen, Orden, TipoConector};

/// Registros en memoria, que anotan lo que se les escribe.
struct Fingidos {
    escritos: RefCell<Vec<(u32, u32)>>,
}

impl Registros for Fingidos {
    fn leer(&self, _: Bloque, _: usize, _: u32) -> u32 {
        0
    }
    fn escribir(&self, _: Bloque, _: usize, _: u32, _: u32) {}
    fn leer_absoluto(&self, palabra: u32) -> u32 {
        let escrito = self.escritos.borrow().iter().rev().find(|e| e.0 == palabra).map(|e| e.1);
        // Lo no escrito vale su propia dirección en los dos medios.
        escrito.unwrap_or(palabra | (palabra << 16))
    }
    fn escribir_absoluto(&self, palabra: u32, valor: u32) {
        self.escritos.borrow_mut().push((palabra, valor));
    }
    fn campana32(&self, _: u32, _: u32) {}
    fn campana64(&self, _: u32, _: u64) {}
    fn pausa_us(&self, _: u64) {}
    fn dormir_us(&self, _: u64) {}
    fn ahora_ns(&self) -> u64 {
        0
    }
}

/// Una imagen mínima y válida con las tablas de órdenes `tablas` (su código).
fn imagen_de_prueba(tablas: &[&[u8]]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x200];
    rom[..3].copy_from_slice(&[0x55, 0xAA, 4]);
    rom[0x30..0x3A].copy_from_slice(b" 761295520");
    let poner = |rom: &mut Vec<u8>, en: usize, v: usize| {
        rom[en..en + 2].copy_from_slice(&(v as u16).to_le_bytes());
    };
    poner(&mut rom, 0x48, 0x50);
    rom[0x54..0x58].copy_from_slice(b"ATOM");
    poner(&mut rom, 0x50 + 0x1E, 0x80);
    poner(&mut rom, 0x50 + 0x20, 0xA0);
    poner(&mut rom, 0x80, 4 + 2 * tablas.len());
    poner(&mut rom, 0xA0, 4);
    let mut en = 0x100;
    for (i, codigo) in tablas.iter().enumerate() {
        poner(&mut rom, 0x84 + 2 * i, en);
        poner(&mut rom, en, 6 + codigo.len());
        rom[en + 2..en + 6].copy_from_slice(&[1, 1, 4, 4]);
        rom[en + 6..en + 6 + codigo.len()].copy_from_slice(codigo);
        en += 6 + codigo.len();
    }
    rom.resize(4 * 512, 0);
    let suma = rom.iter().fold(0u8, |s, b| s.wrapping_add(*b));
    let ultimo = rom.len() - 1;
    rom[ultimo] = 0u8.wrapping_sub(suma);
    rom
}

/// Atributo de una instrucción: espacio del origen, parte del origen y campo de destino.
const fn atributo(origen: u8, parte: u8, destino: u8) -> u8 {
    origen | (parte << 3) | (destino << 6)
}

fn correr(tablas: &[&[u8]], parametros: &mut [u32]) -> R<Vec<(u32, u32)>> {
    let mut atom = Atom::nuevo(&imagen_de_prueba(tablas))?;
    let regs = Fingidos { escritos: RefCell::new(Vec::new()) };
    atom.ejecutar(&regs, Orden::Indice(0), parametros)?;
    Ok(regs.escritos.into_inner())
}

fn exigir(que: &str, hay: u32, debe: u32) -> R<()> {
    if hay == debe {
        Ok(())
    } else {
        Err(Falla::nueva(alloc::format!("{}: dio {:#x} y debe dar {:#x}", que, hay, debe)))
    }
}

/// Cálculos, partes de palabra, saltos, selector, llamada y registros.
fn interprete() -> R<String> {
    const IMM: u8 = 5;
    const PS: u8 = 1;
    let principal: &[u8] = &[
        // PS0 = 10; PS0 += 5; PS0 -= 1.
        2, atributo(IMM, 0, 0), 0, 10, 0, 0, 0,
        44, atributo(IMM, 0, 0), 0, 5, 0, 0, 0,
        50, atributo(IMM, 0, 0), 0, 1, 0, 0, 0,
        // Byte 1 de PS1 = 0xAB (parte 5: bits 15..8).
        2, atributo(IMM, 5, 1), 1, 0xAB,
        // PS2 = 0xF0; máscara 0x30 y luego O 5.
        2, atributo(IMM, 0, 0), 2, 0xF0, 0, 0, 0,
        93, atributo(IMM, 0, 0), 2, 0x30, 0, 0, 0, 5, 0, 0, 0,
        // REG[0x1234] = PS0; PS3 = REG[0x1234] corrido 4 (palabra entera).
        1, atributo(PS, 0, 0), 0x34, 0x12, 0,
        2, atributo(0, 0, 0), 3, 0x34, 0x12,
        110, atributo(IMM, 4, 0), 3, 4,
        // Si PS0 == 14, salta por encima de PS4 = 1.
        61, atributo(IMM, 0, 0), 0, 14, 0, 0, 0,
        68, 0, 0,
        2, atributo(IMM, 0, 0), 4, 1, 0, 0, 0,
    ];
    let mut codigo = principal.to_vec();
    // El destino del salto es relativo al principio de la tabla (cabecera de 6).
    let salto = codigo.len() - 7;
    let destino = (6 + codigo.len()) as u16;
    codigo[salto - 2..salto].copy_from_slice(&destino.to_le_bytes());
    // Selector sobre PS0: el caso 14 salta a marcar PS5.
    let selector = codigo.len();
    codigo.extend_from_slice(&[66, atributo(PS, 0, 0), 0, 0x63, 14, 0, 0, 0, 0, 0]);
    codigo.extend_from_slice(&FIN_DE_CASOS.to_le_bytes());
    // Sin caso que valga se termina aquí mismo.
    codigo.push(91);
    let caso = (6 + codigo.len()) as u16;
    codigo[selector + 8..selector + 10].copy_from_slice(&caso.to_le_bytes());
    // PS5 = 7; 7 * 100 en el cociente a PS6; llama a la tabla 1; fin.
    codigo.extend_from_slice(&[
        2, atributo(IMM, 0, 0), 5, 7, 0, 0, 0,
        32, atributo(IMM, 0, 0), 5, 100, 0, 0, 0,
        2, atributo(2, 0, 0), 6, 0x40,
        82, 1,
        91,
    ]);
    // La llamada ve los parámetros desplazados una palabra (su PS de 4 bytes).
    let llamada: &[u8] = &[2, atributo(IMM, 0, 0), 6, 0x99, 0, 0, 0, 91];
    let mut p = [0u32; 8];
    let escritos = correr(&[&codigo, llamada], &mut p)?;
    exigir("suma y resta", p[0], 14)?;
    exigir("byte suelto", p[1], 0xAB00)?;
    exigir("máscara", p[2], 0x35)?;
    exigir("registro y corrimiento", p[3], 14 << 4)?;
    exigir("salto", p[4], 0)?;
    exigir("selector", p[5], 7)?;
    exigir("producto", p[6], 700)?;
    exigir("llamada", p[7], 0x99)?;
    if escritos != [(0x1234, 14)] {
        return Err(Falla::nueva(alloc::format!("escrituras: {:x?}", escritos)));
    }
    Ok("cálculo, partes, máscara, registros, salto, selector y llamada".to_string())
}

/// Un ciclo sin salida y un código sin definición terminan en error, con rastro.
fn topes() -> R<String> {
    let ciclo: &[u8] = &[67, 6, 0, 91];
    let desconocido: &[u8] = &[100, 91];
    let mut partes = String::new();
    for (que, codigo) in [("ciclo", ciclo), ("código 100", desconocido)] {
        match correr(&[codigo], &mut [0; 4]) {
            Ok(_) => return Err(Falla::nueva(alloc::format!("{}: terminó sin error", que))),
            Err(f) if f.texto.contains("tabla 0 @") => {
                let _ = write!(partes, "{}: {}; ", que, f.texto.lines().next().unwrap_or(""));
            }
            Err(f) => return Err(Falla::nueva(alloc::format!("{}: error sin rastro: {}", que, f))),
        }
    }
    Ok(partes)
}

/// Una imagen dañada se rechaza.
fn validacion() -> R<String> {
    let buena = imagen_de_prueba(&[&[91]]);
    Atom::nuevo(&buena)?;
    let mut mala = buena.clone();
    mala[0x101] ^= 0xFF;
    let cortada = &buena[..0x300];
    for (que, imagen) in [("suma", mala.as_slice()), ("cortada", cortada), ("vacía", &[][..])] {
        if Atom::nuevo(imagen).is_ok() {
            return Err(Falla::nueva(alloc::format!("aceptó una imagen {}", que)));
        }
    }
    Ok("rechaza suma mala, imagen cortada y vacía".to_string())
}

/// Recorre todos los caminos de una tabla de órdenes y descifra cada instrucción.
fn recorrer(atom: &Atom, inicio: usize) -> R<usize> {
    let imagen = Imagen(&atom.rom);
    let fin = inicio + usize::from(imagen.u16(inicio)?);
    let mut vistas = vec![false; fin.saturating_sub(inicio)];
    let mut pendientes = vec![inicio + 6];
    let mut cuantas = 0;
    while let Some(en) = pendientes.pop() {
        if en < inicio + 6 || en >= fin {
            return Err(Falla::nueva(alloc::format!("un camino sale de la tabla en {:#x}", en)));
        }
        if core::mem::replace(&mut vistas[en - inicio], true) {
            continue;
        }
        cuantas += 1;
        let mut lector = Lector { imagen, en };
        match lector.instruccion()? {
            Instruccion::Fin => continue,
            Instruccion::Saltar(condicion, destino) => {
                pendientes.push(inicio + usize::from(destino));
                if condicion == Condicion::Siempre {
                    continue;
                }
            }
            Instruccion::Selector { origen, casos } => {
                let mut lista = Lector { imagen, en: casos };
                while imagen.u16(lista.en)? != FIN_DE_CASOS {
                    lista.u8()?;
                    lista.inmediato(origen.alineacion)?;
                    pendientes.push(inicio + usize::from(lista.u16()?));
                }
            }
            _ => {}
        }
        pendientes.push(lector.en);
    }
    Ok(cuantas)
}

fn ordenes(atom: &Atom) -> R<String> {
    let (mut tablas, mut instrucciones) = (0, 0);
    let mut fallos = String::new();
    for i in 0..atom.cuantas(atom.ordenes) {
        let en = atom.entrada(atom.ordenes, i);
        if en == 0 {
            continue;
        }
        tablas += 1;
        match recorrer(atom, en) {
            Ok(n) => instrucciones += n,
            Err(f) => {
                let _ = write!(fallos, "tabla {}: {}; ", i, f);
            }
        }
    }
    if !fallos.is_empty() {
        return Err(Falla::nueva(fallos));
    }
    let mut s = alloc::format!("{} tablas, {} instrucciones descifradas;", tablas, instrucciones);
    for orden in [
        Orden::CodificadorDig,
        Orden::RelojPixel,
        Orden::EncendidoBloques,
        Orden::BlanquearCrtc,
        Orden::EncenderCrtc,
        Orden::RelojSmu,
        Orden::RelojPantalla,
        Orden::TiemposCrtc,
        Orden::Transmisor,
    ] {
        match atom.revision_orden(orden) {
            Some((f, c)) => {
                let _ = write!(s, " {} {}.{},", orden.nombre(), f, c);
            }
            None => return Err(Falla::nueva(alloc::format!("falta la orden {}", orden.nombre()))),
        }
    }
    Ok(s)
}

fn conectores(atom: &Atom) -> R<String> {
    let lista = atom.conectores()?;
    let mut s = String::new();
    for c in &lista {
        let _ = write!(
            s,
            "{:?} (objeto {:#06x}, PHY {}, DDC {:?}, HPD {:?}); ",
            c.tipo,
            c.objeto,
            c.transmisor,
            c.ddc.map(|d| d.linea + 1),
            c.hpd.map(|h| h.numero)
        );
    }
    for tipo in [TipoConector::Hdmi, TipoConector::DisplayPort] {
        if !lista.iter().any(|c| c.tipo == tipo && c.ddc.is_some() && c.hpd.is_some()) {
            return Err(Falla::nueva(alloc::format!("falta {:?} con DDC y HPD en: {}", tipo, s)));
        }
    }
    Ok(s)
}

fn tablas(atom: &Atom) -> R<String> {
    let f = atom.firmware()?;
    let p = atom.pantalla()?;
    let s = atom.smu()?;
    let i = atom.integrado()?;
    if f.direccion_video == 0 || f.reloj_memoria_khz == 0 || p.reloj_pantalla_khz == 0 || s.referencia_khz == 0 {
        return Err(Falla::nueva(alloc::format!("relojes o memoria en cero: {:?} {:?} {:?}", f, p, s)));
    }
    Ok(alloc::format!("{:?}; {:?}; {:?}; {:?}", f, p, s, i))
}

/// Todas las comprobaciones, con la imagen de la gráfica de esta máquina.
pub fn probar(rom: &[u8]) -> Vec<(String, R<String>)> {
    let mut r = vec![
        ("intérprete".to_string(), interprete()),
        ("topes y rastro".to_string(), topes()),
        ("validación de la imagen".to_string(), validacion()),
    ];
    match Atom::nuevo(rom) {
        Ok(atom) => {
            r.push(("BIOS de video".to_string(), Ok(alloc::format!("{}, {} bytes", atom.nombre(), atom.rom.len()))));
            r.push(("tablas de órdenes".to_string(), ordenes(&atom)));
            r.push(("conectores".to_string(), conectores(&atom)));
            r.push(("tablas de datos".to_string(), tablas(&atom)));
        }
        Err(f) => r.push(("BIOS de video".to_string(), Err(f))),
    }
    r
}
