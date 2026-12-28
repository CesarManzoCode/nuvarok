//! Personas y discos.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques};
use disco::gpt::{self, TablaGpt};
use entorno::ancla::{Bloques, Disco};
use entorno::sistema::TIPO_SISTEMA;
use usuarios::modelo::{NuevoUsuario, Sujeto, nombre_valido};

use crate::archivos_ordenes::tamano;
use crate::consola::Consola;
use crate::shell::{Es, Hecho, Shell};

/// Un aparato que deja de escribir cuando se pulsa ctrl+C: así se corta un formateo.
struct Cortable<'a> {
    bloques: Bloques<'a>,
    consola: &'a Consola,
}

impl AparatoBloques for Cortable<'_> {
    fn tamano_bloque(&self) -> usize {
        self.bloques.tamano_bloque()
    }

    fn cantidad_bloques(&self) -> u64 {
        self.bloques.cantidad_bloques()
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        self.bloques.leer(bloque, destino)
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.consola.seguir().map_err(|_| ErrorBloques::Aparato(nv::Error::Interrumpido as u64))?;
        self.bloques.escribir(bloque, origen)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.bloques.vaciar()
    }

    fn solo_lectura(&self) -> bool {
        self.bloques.solo_lectura()
    }
}

fn azar() -> Result<[u8; 16], String> {
    let mut b = [0; 16];
    nv::llamada::azar_obtener(&mut b).map_err(|e| format!("sin números al azar: {}", e.nombre()))?;
    Ok(b)
}

/// `512M`, `10G`… en bytes.
fn bytes_de(texto: &str) -> Option<u64> {
    let (n, por) = match texto.chars().last()? {
        'K' | 'k' => (&texto[..texto.len() - 1], 1u64 << 10),
        'M' | 'm' => (&texto[..texto.len() - 1], 1 << 20),
        'G' | 'g' => (&texto[..texto.len() - 1], 1 << 30),
        'T' | 't' => (&texto[..texto.len() - 1], 1 << 40),
        _ => (texto, 1),
    };
    n.parse::<u64>().ok()?.checked_mul(por).filter(|v| *v > 0)
}

fn tipo_de(nombre: &str) -> Result<[u8; 16], String> {
    let guid = match nombre {
        "linux" => "0FC63DAF-8483-4772-8E79-3D69D8477DE4",
        "datos" => "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7",
        "efi" => "C12A7328-F81F-11D2-BA4B-00A0C93EC93B",
        "sistema" => TIPO_SISTEMA,
        g => g,
    };
    gpt::guid_de_texto(guid).ok_or_else(|| format!("«{}» no es un tipo: linux, datos, efi, sistema o un GUID", nombre))
}

impl Shell {
    pub fn personas(&mut self, orden: &str, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match (orden, &args[..]) {
            ("yo", []) => {
                let i = self.propias().yo().map_err(|e| e.to_string())?;
                let dueno = if i.dueno { ", dueño de la máquina" } else { "" };
                let s = format!("{} (usuario {}, grupo {}{}); sesión {}", i.nombre, i.uid, i.gid, dueno, i.sesion);
                self.linea(es, &s);
            }
            ("contraseña", []) => {
                let vieja = self.consola.clave("contraseña actual: ")?;
                let nueva = self.consola.clave_nueva("contraseña nueva")?;
                self.propias().cambiar_contrasena(&vieja.0, &nueva.0).map_err(|e| e.to_string())?;
                self.linea(es, "contraseña cambiada");
            }
            ("usuarios", [] | ["listar"]) => {
                for u in self.cuentas().listar_usuarios().map_err(|e| e.to_string())? {
                    let marcas = format!("{}{}", if u.dueno { " dueño" } else { "" }, if u.bloqueado { " bloqueada" } else { "" });
                    self.linea(es, &format!("{:>6} {:<20} {}{}", u.uid, u.nombre, u.inicio, marcas));
                }
            }
            ("usuarios", ["alta", nombre]) => {
                if !nombre_valido(nombre) {
                    return Err(format!("«{}» no vale: minúsculas, dígitos, «_», «-» y «.», sin empezar con dígito, «-» ni «.», hasta 32", nombre));
                }
                let clave = self.consola.clave_nueva("su contraseña")?;
                let cuentas = self.cuentas();
                let casa = format!("/personas/{}", nombre);
                let nuevo = NuevoUsuario { nombre: String::from(*nombre), inicio: casa.clone(), ..NuevoUsuario::default() };
                let (uid, _) = cuentas.alta_usuario(&nuevo, true).map_err(|e| e.to_string())?;
                cuentas.fijar_contrasena(nombre, &clave.0).map_err(|e| {
                    format!("la cuenta quedó creada pero sin contraseña ({}); puede quitarla con «usuarios baja {}»", e, nombre)
                })?;
                self.linea(es, &format!("alta de {} (usuario {}), en {}", nombre, uid, casa));
            }
            ("usuarios", ["baja", nombre]) => {
                self.consola.confirmar(&format!("Se borra la cuenta «{}».", nombre))?;
                self.cuentas().baja_usuario(nombre).map_err(|e| e.to_string())?;
                self.linea(es, "cuenta borrada; sus archivos siguen donde estaban");
            }
            ("grupos", [] | ["listar"]) => {
                let c = self.cuentas();
                let personas = c.listar_usuarios().unwrap_or_default();
                for g in c.listar_grupos().map_err(|e| e.to_string())? {
                    let miembros: Vec<String> = g
                        .miembros
                        .iter()
                        .map(|m| personas.iter().find(|u| u.uid == *m).map_or_else(|| m.to_string(), |u| u.nombre.clone()))
                        .collect();
                    self.linea(es, &format!("{:>6} {:<20} {}", g.gid, g.nombre, miembros.join(", ")));
                }
            }
            ("grupos", ["alta", g]) => {
                self.cuentas().alta_grupo(g, None).map_err(|e| e.to_string())?;
            }
            ("grupos", ["baja", g]) => self.cuentas().baja_grupo(g).map_err(|e| e.to_string())?,
            ("grupos", ["meter", g, u]) => self.cuentas().agregar_miembro(g, u).map_err(|e| e.to_string())?,
            ("grupos", ["sacar", g, u]) => self.cuentas().quitar_miembro(g, u).map_err(|e| e.to_string())?,
            ("derechos", [] | ["ver"]) => {
                let (dueno, v) = self.propias().derechos().map_err(|e| e.to_string())?;
                if dueno {
                    self.linea(es, "es el dueño de la máquina: tiene todos");
                } else if v.is_empty() {
                    self.linea(es, "sin derechos escritos");
                }
                v.iter().for_each(|d| self.linea(es, d));
            }
            ("derechos", [accion @ ("dar" | "quitar"), quien, derecho]) => {
                let sujeto = match quien.strip_prefix('@') {
                    Some(g) => Sujeto::Grupo(String::from(g)),
                    None => Sujeto::Usuario(String::from(*quien)),
                };
                let c = self.cuentas();
                let hecho = if *accion == "dar" { c.dar_derecho(&sujeto, derecho) } else { c.quitar_derecho(&sujeto, derecho) };
                hecho.map_err(|e| e.to_string())?;
            }
            _ => return Err(format!("ver «ayuda {}»", orden)),
        }
        Ok(())
    }

    fn disco(&self, id: &str) -> Result<Disco, String> {
        let discos = self.ancla.discos().map_err(|f| f.to_string())?;
        id.parse()
            .ok()
            .and_then(|n: u32| discos.into_iter().find(|d| d.id == n))
            .ok_or_else(|| format!("no hay disco «{}» (ver «discos»)", id))
    }

    fn leer_tabla(&self, d: &Disco) -> Result<TablaGpt, String> {
        let mut b = self.ancla.bloques(d, 0, d.bloques);
        TablaGpt::leer(&mut b).map_err(|e| con_fallo(e, &b))
    }

    fn escribir_tabla(&self, d: &Disco, t: &TablaGpt) -> Result<(), String> {
        let mut b = self.ancla.bloques(d, 0, d.bloques);
        t.escribir(&mut b).map_err(|e| con_fallo(e, &b))
    }

    /// Primer bloque y cantidad de la partición `n` del disco.
    fn particion(&self, d: &Disco, n: &str) -> Result<(u64, u64, String), String> {
        let t = self.leer_tabla(d)?;
        let indice: u32 = n.parse().map_err(|_| format!("«{}» no es un número de partición", n))?;
        let p = t.particiones.iter().find(|p| p.indice == indice).ok_or_else(|| format!("el disco {} no tiene la partición {}", d.id, n))?;
        let que = format!("la partición {} «{}» ({}) del disco {} «{}»", n, p.nombre(), tamano(p.sectores() * u64::from(d.tamano_bloque)), d.id, d.nombre);
        Ok((p.primer_lba, p.sectores(), que))
    }

    pub fn discos(&mut self, orden: &str, args: &[String], es: &mut Es) -> Hecho {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        match (orden, &args[..]) {
            ("discos", []) => {
                for d in self.ancla.discos().map_err(|f| f.to_string())? {
                    let marcas = format!("{}{}", if d.armado { " RAID" } else if d.interno { " interno" } else { " USB" }, if d.arranque { " arranque" } else { "" });
                    self.linea(es, &format!("{:>3}  {:<32} {:>12}{}", d.id, d.nombre, tamano(d.bytes()), marcas));
                }
                let fs: alloc::rc::Rc<Archivos> = self.fs();
                for m in fs.montajes().map_err(|e| e.to_string())? {
                    self.linea(es, &format!("montado: {} ({}) de {}", m.punto, m.formato, m.origen));
                }
            }
            ("particiones", ["ver", id]) => {
                let d = self.disco(id)?;
                let t = self.leer_tabla(&d)?;
                let b = u64::from(d.tamano_bloque);
                let sistema = gpt::guid_de_texto(TIPO_SISTEMA);
                self.linea(es, &format!("disco {} «{}», {}", d.id, d.nombre, tamano(d.bytes())));
                for p in &t.particiones {
                    let tipo = if Some(p.tipo) == sistema {
                        String::from("sistema de Nuvarok")
                    } else {
                        gpt::nombre_de_tipo(&p.tipo).map_or_else(|| gpt::guid_a_texto(&p.tipo), String::from)
                    };
                    let s = format!("{:>3}  desde {:>12}  {:>12}  {:<20} {}", p.indice, p.primer_lba, tamano(p.sectores() * b), p.nombre(), tipo);
                    self.linea(es, &s);
                }
                for (primero, cantidad) in t.libres() {
                    self.linea(es, &format!("libre desde {:>12}  {:>12}", primero, tamano(cantidad * b)));
                }
            }
            ("particiones", ["nueva", id]) => {
                let d = self.disco(id)?;
                self.consola.confirmar(&format!(
                    "Se escribe una tabla nueva y vacía en el disco {} «{}» ({}): se pierden TODAS sus particiones y lo que tengan.",
                    d.id,
                    d.nombre,
                    tamano(d.bytes())
                ))?;
                self.escribir_tabla(&d, &TablaGpt::nueva(d.tamano_bloque, d.bloques, azar()?))?;
                self.linea(es, "tabla nueva escrita");
            }
            ("particiones", ["agregar", id, cuanto, nombre, resto @ ..]) if resto.len() <= 1 => {
                let d = self.disco(id)?;
                let mut t = self.leer_tabla(&d)?;
                let tipo = tipo_de(resto.first().copied().unwrap_or("linux"))?;
                let por_bloque = u64::from(d.tamano_bloque);
                let mayor = t.libres().into_iter().max_by_key(|l| l.1);
                let (primero, cantidad) = if *cuanto == "max" {
                    mayor.ok_or("no queda espacio libre")?
                } else {
                    let bytes = bytes_de(cuanto).ok_or_else(|| format!("«{}» no es un tamaño: 512M, 10G, max", cuanto))?;
                    // Enteros de 1 MiB.
                    let bloques = bytes.div_ceil(1 << 20).saturating_mul((1 << 20) / por_bloque);
                    let hueco = t.libres().into_iter().find(|l| l.1 >= bloques);
                    (hueco.ok_or_else(|| format!("no hay un hueco libre de {}", tamano(bytes)))?.0, bloques)
                };
                let n = t.agregar(tipo, nombre, primero, cantidad, azar()?)?;
                self.escribir_tabla(&d, &t)?;
                self.linea(es, &format!("partición {} de {} agregada (sin formato)", n, tamano(cantidad * por_bloque)));
            }
            ("particiones", ["quitar", id, n]) => {
                let d = self.disco(id)?;
                let (_, _, que) = self.particion(&d, n)?;
                self.consola.confirmar(&format!("Se quita {}: lo que tenga queda perdido.", que))?;
                let mut t = self.leer_tabla(&d)?;
                t.quitar(n.parse().map_err(|_| String::from("número de partición inválido"))?)?;
                self.escribir_tabla(&d, &t)?;
                self.linea(es, "partición quitada");
            }
            ("formatear", [formato, id, n, resto @ ..]) if resto.len() <= 1 => {
                if !matches!(*formato, "ext4" | "ntfs") {
                    return Err(format!("no sé formatear «{}»: hay ext4 y ntfs", formato));
                }
                let d = self.disco(id)?;
                let (primero, cantidad, que) = self.particion(&d, n)?;
                let etiqueta = resto.first().copied().unwrap_or("");
                self.consola.confirmar(&format!("Se formatea en {} {}: se pierde todo lo que tiene.", formato, que))?;
                let aparato = Cortable { bloques: self.ancla.bloques(&d, primero, cantidad), consola: &self.consola };
                let ahora = nv::tiempo::pared() / 1_000_000_000;
                let fallo = |e: String, a: &Cortable<'_>| {
                    a.consola.seguir().err().map_or_else(|| con_fallo(e, &a.bloques), |c| format!("{}: la partición quedó a medio formatear", c))
                };
                let vaciado = if *formato == "ext4" {
                    let op = ext4::OpcionesFormato { etiqueta: String::from(etiqueta), uuid: azar()?, ahora_s: ahora };
                    match ext4::formatear(aparato, &op) {
                        Ok(mut a) => a.vaciar().map_err(|e| format!("{:?}", e)),
                        Err(e) => {
                            let texto = e.to_string();
                            Err(fallo(texto, &e.aparato))
                        }
                    }
                } else {
                    let serie = azar()?;
                    let mut ocho = [0; 8];
                    ocho.copy_from_slice(&serie[..8]);
                    let op = ntfs::OpcionesFormato {
                        etiqueta: etiqueta.as_bytes().to_vec(),
                        hora: comun::archivos::Tiempo { segundos: ahora, nanosegundos: 0 },
                        numero_serie: u64::from_le_bytes(ocho),
                        ..ntfs::OpcionesFormato::default()
                    };
                    match ntfs::formatear(aparato, &op) {
                        Ok(mut a) => a.vaciar().map_err(|e| format!("{:?}", e)),
                        Err(e) => Err(fallo(e.error.to_string(), &e.aparato)),
                    }
                };
                vaciado?;
                self.linea(es, "formateada");
            }
            ("montar", [id, n, punto, resto @ ..]) => {
                let solo = resto.contains(&"-l");
                let formato = resto.iter().find(|a| **a != "-l").copied().unwrap_or("");
                let d = self.disco(id)?;
                let (primero, cantidad, _) = self.particion(&d, n)?;
                let punto = self.ruta(punto);
                if self.fs().atributos(&punto).is_err() {
                    self.fs().crear_directorio(&punto, 0o755).map_err(|e| format!("{}: {}", punto, e))?;
                }
                let dijo = self.ancla.montar(d.id, primero, cantidad, &punto, formato, solo).map_err(|f| f.to_string())?;
                self.linea(es, &format!("montado en {} {}", punto, dijo));
            }
            ("desmontar", [punto]) => {
                let punto = self.ruta(punto);
                self.ancla.desmontar(&punto).map_err(|f| f.to_string())?;
                self.linea(es, "desmontado");
            }
            _ => return Err(format!("ver «ayuda {}»", orden)),
        }
        Ok(())
    }
}

/// El texto del error y, si el disco dio uno, el completo de `ancla`.
fn con_fallo(e: String, b: &Bloques<'_>) -> String {
    match b.ultimo_fallo() {
        Some(f) => format!("{}: {}", e, f),
        None => e,
    }
}
