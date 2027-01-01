//! `execve`: guiones con `#!`, ELF estáticos y dinámicos, la pila inicial y el
//! vector auxiliar.
//!
//! El programa nuevo se arma entero en otro proceso del núcleo mientras el
//! viejo sigue intacto (`preparar`): si algo falla, no pasó nada. Después el
//! mismo `Hilo` de Linux se viste con él (`vestir`) y lo sigue un hilo del
//! núcleo nuevo, que arranca lo último que hace el viejo (`relevar`).

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca as nv;
use nv::interfaz::EstadoHuesped;

use super::bucle::{self, Comienzo};
use super::{fin, futex, landlock, prctl, ptrace, rseq};
use crate::archivo::{Abierto, Estado, modo, o};
use crate::archivos::rutas::{self, ACTUAL, Lugar, Opciones};
use crate::errno::{Errno, Res};
use crate::espera::ev;
use crate::hilo::{self, Hilo};
use crate::memoria::EspacioLinux;
use crate::memoria::llamadas::{Pedido, mapa};
use crate::memoria::zonas::{GUARDA_PILA, MINIMA, PAGINA, TOPE, prot};
use crate::proceso::TABLA;
use crate::procesos::espacios::{Id, id_visto};
use crate::senales::{self, SenalesHilo, num};
use crate::sistema::{Credenciales, identidad, limite, sudo, vdso};
use crate::usuario::{self, Destino, FIN};

/// Lo que devuelve un `exec` que salió bien, para `bucle`: sigue el hilo que
/// quedó en `DatosProceso::relevo`. Nunca llega al programa.
pub const RELEVO: Errno = Errno(1024);

/// `ELIBBAD`: el intérprete no es un ELF que sirva.
const ELIBBAD: Errno = Errno(80);

/// Bytes de un archivo con que se decide qué es.
const CABECERA: usize = 256;
/// Lo que se lee de entrada: ahí suelen caer también la tabla de segmentos y
/// la ruta del intérprete, y no hay que volver a pedirlas.
const PRINCIPIO: u64 = 4096;
/// `#!` de `#!` como mucho.
const NIVELES: u32 = 5;
/// Una cadena de los argumentos, y lo mínimo que se deja a todos.
const MAXIMO_CADENA: usize = 128 * 1024;
const MINIMO_ARGUMENTOS: u64 = 128 * 1024;
const MAXIMO_ARGUMENTOS: u64 = 6 << 20;

/// Pila que se mapea de entrada, además de los argumentos.
const PILA_INICIAL: u64 = 128 * 1024;
/// Páginas de azar en la pila, en `mmap` y en un programa independiente, y
/// bytes en el montículo.
const AZAR_PILA: u64 = 1 << 22;
const AZAR_MAPEOS: u64 = 1 << 28;
const AZAR_MONTICULO: u64 = 32 << 20;
/// `ADDR_NO_RANDOMIZE`.
const SIN_AZAR: u64 = 0x004_0000;
/// Lo que se quita de `personality` al ganar privilegios.
const INSEGURAS: u64 = 0x004_0000 | 0x010_0000 | 0x020_0000 | 0x040_0000;

const SETUID: u32 = 0o4000;
const SETGID: u32 = 0o2000;

/// Qué programa se pide.
pub struct Origen<'a> {
    dirfd: i32,
    ruta: &'a [u8],
    opciones: Opciones,
    /// Un guion no podrá volver a abrirlo: su descriptor se cierra.
    se_cierra: bool,
}

impl<'a> Origen<'a> {
    pub fn ruta(ruta: &'a [u8]) -> Origen<'a> {
        Origen { dirfd: ACTUAL, ruta, opciones: Opciones::default(), se_cierra: false }
    }

    /// El nombre con que lo ven un guion y `AT_EXECFN`.
    fn nombre(&self) -> Vec<u8> {
        if self.dirfd == ACTUAL || self.ruta.first() == Some(&b'/') {
            return self.ruta.to_vec();
        }
        let mut n = format!("/dev/fd/{}", self.dirfd).into_bytes();
        if !self.ruta.is_empty() {
            n.push(b'/');
            n.extend_from_slice(self.ruta);
        }
        n
    }
}

/// Un programa cargado, listo para que un hilo lo tome.
pub struct Imagen {
    memoria: Arc<EspacioLinux>,
    entrada: u64,
    pila: u64,
    credenciales: Arc<Credenciales>,
    /// Ganó privilegios: no se fía de quien lo llamó.
    seguro: bool,
    ejecutable: String,
    nombre: String,
    argumentos: Vec<u8>,
    entorno: Vec<u8>,
    auxv: Vec<u8>,
}

// ---------------------------------------------------------------------------
// Abrir
// ---------------------------------------------------------------------------

/// Un archivo que se puede ejecutar, con su principio.
struct Programa {
    abierto: Arc<Abierto>,
    estado: Estado,
    lugar: Lugar,
    principio: Vec<u8>,
}

fn puede_ejecutar(h: &Hilo, e: &Estado) -> bool {
    let c = h.credenciales();
    // A root le basta que alguien pueda.
    if c.puede(1) {
        return e.modo & 0o111 != 0;
    }
    let bit = if c.fsuid == e.dueno {
        0o100
    } else if c.es_del_grupo(e.grupo) {
        0o010
    } else {
        0o001
    };
    e.modo & bit != 0
}

fn con_opcion(l: &Lugar, cual: &str) -> bool {
    l.montaje.as_ref().is_some_and(|m| m.con_opcion(cual))
}

impl Programa {
    fn abrir(h: &Hilo, origen: &Origen<'_>) -> Res<Programa> {
        let mut lugar = rutas::resolver(h, origen.dirfd, origen.ruta, origen.opciones)?;
        if landlock::de_archivos(h).is_some() {
            // Que lo comprobado sea lo que se abre.
            lugar = rutas::sostener(h, &lugar)?;
        }
        let estado = lugar.nodo.estado(h)?;
        if origen.opciones.sin_seguir_ultimo && estado.es(modo::ENLACE) {
            return Err(Errno::ELOOP);
        }
        if !estado.es(modo::REGULAR) || con_opcion(&lugar, "noexec") || !puede_ejecutar(h, &estado) {
            return Err(Errno::EACCES);
        }
        landlock::al_ejecutar(h, &lugar, &estado)?;
        let archivo = lugar.nodo.clone().abrir(h, o::SOLO_LEER)?;
        let abierto = Abierto::nuevo(archivo, o::SOLO_LEER, Some(lugar.clone()));
        // Pasar del fin costaría otra lectura solo para saber que acabó.
        let largo = estado.tamano.clamp(CABECERA as u64, PRINCIPIO) as usize;
        let principio = leer(h, &abierto, 0, largo)?;
        Ok(Programa { abierto, estado, lugar, principio })
    }

    /// Los bytes con que se decide qué es.
    fn cabeza(&self) -> &[u8] {
        &self.principio[..self.principio.len().min(CABECERA)]
    }

    /// Como `leer`, sin volver al archivo si ya se leyó.
    fn parte(&self, h: &Hilo, posicion: u64, largo: usize) -> Res<Vec<u8>> {
        let leido = usize::try_from(posicion).ok().and_then(|d| self.principio.get(d..d.checked_add(largo)?));
        match leido {
            Some(b) => Ok(b.to_vec()),
            None => leer(h, &self.abierto, posicion, largo),
        }
    }
}

/// Hasta `largo` bytes desde `posicion`; menos solo si el archivo acaba.
fn leer(h: &Hilo, a: &Abierto, posicion: u64, largo: usize) -> Res<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(largo).map_err(|_| Errno::ENOMEM)?;
    while v.len() < largo {
        let desde = posicion.checked_add(v.len() as u64).ok_or(Errno::ENOEXEC)?;
        let falta = largo - v.len();
        if a.archivo.leer(h, desde, &mut Destino::propia(&mut v, falta), true)? == 0 {
            break;
        }
    }
    Ok(v)
}

/// El renglón `#!` de un guion: el intérprete y su único argumento.
fn guion(cabeza: &[u8]) -> Res<Option<(Vec<u8>, Option<Vec<u8>>)>> {
    let Some(resto) = cabeza.strip_prefix(b"#!") else {
        return Ok(None);
    };
    let blanco = |c: &u8| *c == b' ' || *c == b'\t';
    let fin = resto.iter().position(|c| *c == b'\n');
    let renglon = &resto[..fin.unwrap_or(resto.len())];
    let renglon = &renglon[renglon.iter().position(|c| !blanco(c)).ok_or(Errno::ENOEXEC)?..];
    let corte = renglon.iter().position(|c| blanco(c) || *c == 0);
    if fin.is_none() && corte.is_none() && cabeza.len() == CABECERA {
        // La ruta no cabe: sería otra.
        return Err(Errno::ENOEXEC);
    }
    let (ruta, argumento) = renglon.split_at(corte.unwrap_or(renglon.len()));
    if ruta.is_empty() {
        return Err(Errno::ENOEXEC);
    }
    let desde = argumento.iter().position(|c| !blanco(c)).unwrap_or(argumento.len());
    let argumento = &argumento[desde..];
    let hasta = argumento.iter().rposition(|c| !blanco(c)).map_or(0, |i| i + 1);
    let argumento = argumento[..hasta].split(|c| *c == 0).next().filter(|a| !a.is_empty());
    Ok(Some((ruta.to_vec(), argumento.map(<[u8]>::to_vec))))
}

// ---------------------------------------------------------------------------
// ELF
// ---------------------------------------------------------------------------

const PT_CARGA: u32 = 1;
const PT_INTERPRETE: u32 = 3;
const PT_CABECERAS: u32 = 6;
const PT_PILA: u32 = 0x6474_e551;

#[derive(Clone, Copy)]
struct Segmento {
    tipo: u32,
    banderas: u32,
    desplazamiento: u64,
    direccion: u64,
    en_archivo: u64,
    en_memoria: u64,
    alineacion: u64,
}

struct Elf {
    independiente: bool,
    entrada: u64,
    tabla: u64,
    segmentos: Vec<Segmento>,
}

fn n16(b: &[u8], i: usize) -> u16 {
    b.get(i..i + 2).and_then(|x| x.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn n32(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).and_then(|x| x.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn n64(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).and_then(|x| x.try_into().ok()).map_or(0, u64::from_le_bytes)
}

/// Permisos de un segmento.
fn permisos(banderas: u32) -> u32 {
    let mut p = 0;
    for (bit, permiso) in [(1, prot::EJECUTAR), (2, prot::ESCRIBIR), (4, prot::LEER)] {
        if banderas & bit != 0 {
            p |= permiso;
        }
    }
    p
}

impl Elf {
    /// Lee y comprueba todo lo que después se usa sin volver a mirar.
    fn leer(h: &Hilo, p: &Programa) -> Res<Elf> {
        const ENTRADA: usize = 56;
        let c = p.cabeza();
        let tipo = n16(c, 16);
        if c.len() < 64 || !c.starts_with(b"\x7fELF") || c[4] != 2 || c[5] != 1 || !matches!(tipo, 2 | 3) || n16(c, 18) != 62 {
            return Err(Errno::ENOEXEC);
        }
        let (tabla, cuantos) = (n64(c, 32), usize::from(n16(c, 56)));
        if usize::from(n16(c, 54)) != ENTRADA || cuantos == 0 || cuantos * ENTRADA > 65536 {
            return Err(Errno::ENOEXEC);
        }
        let crudo = p.parte(h, tabla, cuantos * ENTRADA)?;
        if crudo.len() < cuantos * ENTRADA {
            return Err(Errno::ENOEXEC);
        }
        let segmentos: Vec<Segmento> = crudo
            .chunks_exact(ENTRADA)
            .map(|b| Segmento {
                tipo: n32(b, 0),
                banderas: n32(b, 4),
                desplazamiento: n64(b, 8),
                direccion: n64(b, 16),
                en_archivo: n64(b, 32),
                en_memoria: n64(b, 40),
                alineacion: n64(b, 48),
            })
            .collect();
        let e = Elf { independiente: tipo == 3, entrada: n64(c, 24), tabla, segmentos };
        let mut hay = false;
        for s in e.cargables() {
            hay = true;
            let bien = s.en_archivo <= s.en_memoria
                && s.direccion.checked_add(s.en_memoria).is_some_and(|f| f <= TOPE - PAGINA)
                && s.desplazamiento.checked_add(s.en_archivo).is_some_and(|f| f <= i64::MAX as u64 - PAGINA)
                && s.desplazamiento % PAGINA == s.direccion % PAGINA;
            if !bien {
                return Err(Errno::EINVAL);
            }
        }
        if hay { Ok(e) } else { Err(Errno::ENOEXEC) }
    }

    fn cargables(&self) -> impl Iterator<Item = &Segmento> {
        self.segmentos.iter().filter(|s| s.tipo == PT_CARGA && s.en_memoria != 0)
    }

    /// Primera página, fin y alineación que piden los segmentos juntos.
    fn extension(&self) -> (u64, u64, u64) {
        let mut r = (u64::MAX, 0, PAGINA);
        for s in self.cargables() {
            r.0 = r.0.min(s.direccion & !(PAGINA - 1));
            r.1 = r.1.max((s.direccion + s.en_memoria).next_multiple_of(PAGINA));
            // Más de 1 GiB no la pide ningún programa de verdad.
            if s.alineacion.is_power_of_two() && s.alineacion <= 1 << 30 {
                r.2 = r.2.max(s.alineacion);
            }
        }
        r
    }

    /// Dónde quedó la tabla de segmentos, ya cargada con `salto` (0 = no está).
    fn cabeceras(&self, salto: u64) -> u64 {
        if let Some(s) = self.segmentos.iter().find(|s| s.tipo == PT_CABECERAS) {
            return salto.wrapping_add(s.direccion);
        }
        self.cargables()
            .find(|s| self.tabla >= s.desplazamiento && self.tabla - s.desplazamiento < s.en_archivo)
            .map_or(0, |s| salto.wrapping_add(s.direccion).wrapping_add(self.tabla - s.desplazamiento))
    }

    /// La ruta de `PT_INTERP`.
    fn interprete(&self, h: &Hilo, p: &Programa) -> Res<Option<Vec<u8>>> {
        let Some(s) = self.segmentos.iter().find(|s| s.tipo == PT_INTERPRETE) else {
            return Ok(None);
        };
        if !(2..=4096).contains(&s.en_archivo) {
            return Err(Errno::ENOEXEC);
        }
        let mut ruta = p.parte(h, s.desplazamiento, s.en_archivo as usize)?;
        if ruta.len() as u64 != s.en_archivo || ruta.pop() != Some(0) {
            return Err(Errno::ENOEXEC);
        }
        if let Some(n) = ruta.iter().position(|c| *c == 0) {
            ruta.truncate(n);
        }
        Ok(Some(ruta))
    }

    /// Mapea los segmentos con `salto` sumado a sus direcciones.
    fn mapear(&self, h: &Hilo, m: &EspacioLinux, p: &Programa, salto: u64) -> Res<()> {
        // El archivo se pide con el primer segmento y los demás usan lo mismo,
        // salvo el que tenga los permisos del anterior: compartiéndolo, los dos
        // saldrían en `/proc/PID/maps` como uno.
        let mut anterior = None;
        for s in self.cargables() {
            let dir = salto + s.direccion;
            let dentro = dir % PAGINA;
            let permisos = permisos(s.banderas);
            let fijo = mapa::PRIVADO | mapa::FIJO;
            let fin_archivo = dir + s.en_archivo;
            let mut anonimo = dir - dentro;
            if s.en_archivo != 0 {
                let mut q = Pedido::nuevo(dir - dentro, s.en_archivo + dentro, permisos, fijo);
                q.archivo = Some((&p.abierto, s.desplazamiento - dentro));
                q.objeto = anterior.take().and_then(|(otros, objeto)| (otros != permisos).then_some(objeto));
                m.mapear_pedido(h, &q)?;
                anterior = m.zonas.tomar().buscar(dir).and_then(|z| z.fuente.as_ref()).map(|f| (permisos, f.objeto.clone()));
                anonimo = fin_archivo.next_multiple_of(PAGINA);
                // Lo que sobra de la última página es `.bss`. En una zona que
                // no se escribe queda lo del archivo, como en Linux.
                if s.en_memoria > s.en_archivo && permisos & prot::ESCRIBIR != 0 && anonimo > fin_archivo {
                    let ceros = [0u8; PAGINA as usize];
                    let n = (anonimo - fin_archivo) as usize;
                    if m.escribir_ajena(fin_archivo, &ceros[..n], false) != n {
                        // El archivo acaba antes que su segmento.
                        return Err(Errno::EFAULT);
                    }
                }
            }
            let fin = (dir + s.en_memoria).next_multiple_of(PAGINA);
            if fin > anonimo {
                m.mapear_pedido(h, &Pedido::nuevo(anonimo, fin - anonimo, permisos, fijo | mapa::ANONIMO))?;
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Preparar
// ---------------------------------------------------------------------------

/// Un número al azar menor que `tope`, o 0 si el programa pidió que no haya.
fn azar(hay: bool, tope: u64) -> Res<u64> {
    if !hay {
        return Ok(0);
    }
    let mut b = [0u8; 8];
    nv::llamada::azar_obtener(&mut b)?;
    Ok(u64::from_le_bytes(b) % tope)
}

/// `AT_HWCAP`: lo que dice CPUID 1 en `edx`.
fn capacidades_procesador() -> u64 {
    let edx: u32;
    // SEGURIDAD: `cpuid` solo lee; `rbx`, que usa el compilador, se guarda y repone.
    unsafe {
        core::arch::asm!(
            "mov {t}, rbx",
            "cpuid",
            "mov rbx, {t}",
            t = out(reg) _,
            inout("eax") 1 => _,
            inout("ecx") 0 => _,
            out("edx") edx,
            options(nostack, preserves_flags),
        );
    }
    u64::from(edx)
}

/// Abre el programa siguiendo los `#!`, que cambian los argumentos.
fn seguir_guiones(h: &Hilo, origen: &Origen<'_>, argumentos: &mut Vec<Vec<u8>>) -> Res<Programa> {
    let mut p = Programa::abrir(h, origen)?;
    let mut nombre = origen.nombre();
    for nivel in 0.. {
        let Some((ruta, argumento)) = guion(p.cabeza())? else {
            break;
        };
        if nivel >= NIVELES {
            return Err(Errno::ELOOP);
        }
        if nivel == 0 && origen.se_cierra {
            // El intérprete no encontraría `/dev/fd/N`.
            return Err(Errno::ENOENT);
        }
        // El primer argumento deja su lugar a la ruta del guion.
        let mut nuevos = Vec::with_capacity(argumentos.len() + 2);
        nuevos.push(ruta.clone());
        nuevos.extend(argumento);
        nuevos.push(nombre);
        nuevos.extend(argumentos.drain(..).skip(1));
        *argumentos = nuevos;
        p = Programa::abrir(h, &Origen::ruta(&ruta))?;
        nombre = ruta;
    }
    Ok(p)
}

/// Con qué credenciales queda, y si ganó privilegios. Solo quien ya llegó como
/// root puede ser otro, o quien abre el sudo con su contraseña al correr `sudo` o
/// `su`; a los demás se les ignora, como en `nosuid`.
fn credenciales(h: &Hilo, p: &Programa, argumentos: &[Vec<u8>]) -> Res<(Arc<Credenciales>, bool)> {
    let e = &p.estado;
    let elevadas = if e.modo & SETUID != 0 && e.dueno == 0 { sudo::elevar(h, &p.lugar, argumentos)? } else { None };
    let abrio = elevadas.is_some();
    let c = elevadas.unwrap_or_else(|| h.credenciales());
    let vale = c.raiz.is_some() && c.espacio.is_none() && !con_opcion(&p.lugar, "nosuid") && !h.proceso.no_privilegios_nuevos.load(Ordering::SeqCst);
    let euid = (vale && e.modo & SETUID != 0).then_some(e.dueno);
    // Sin permiso de ejecutar para el grupo, ese bit es de otra cosa.
    let egid = (vale && e.modo & SETGID != 0 && e.modo & 0o010 != 0).then_some(e.grupo);
    let nuevas = identidad::con_ids(&c, euid, egid)?;
    // El entorno es de quien lo llamó, aunque ya sea root del todo (`su`).
    let seguro = abrio || nuevas.euid != nuevas.uid || nuevas.egid != nuevas.gid;
    Ok((nuevas, seguro))
}

/// Carga el programa en un proceso del núcleo aparte, sin tocar nada de `h`.
/// `espacio`: uno vacío ya creado (el del primer proceso de un trabajo).
pub fn preparar(
    h: &Hilo,
    origen: Origen<'_>,
    mut argumentos: Vec<Vec<u8>>,
    entorno: Vec<Vec<u8>>,
    espacio: Option<Arc<EspacioLinux>>,
) -> Res<Imagen> {
    if argumentos.is_empty() {
        argumentos.push(Vec::new());
    }
    let nombre = origen.nombre();
    let p = seguir_guiones(h, &origen, &mut argumentos)?;
    let (nuevas, seguro) = credenciales(h, &p, &argumentos)?;
    let elf = Elf::leer(h, &p)?;
    let interprete = match elf.interprete(h, &p)? {
        None => None,
        Some(ruta) => {
            let i = Programa::abrir(h, &Origen::ruta(&ruta))?;
            let e = Elf::leer(h, &i).map_err(|e| if e == Errno::ENOEXEC { ELIBBAD } else { e })?;
            Some((i, e))
        }
    };

    let limites = h.proceso.limites.tomar().0;
    let personalidad = h.proceso.personalidad.load(Ordering::Relaxed);
    let con_azar = personalidad & SIN_AZAR == 0 || seguro;
    let m = match espacio {
        Some(m) => m,
        None => Arc::new(EspacioLinux::nuevo(&format!("linux {}", h.proceso.pid))?),
    };

    // La pila arriba y, dejándole lo que puede crecer, los mapeos debajo.
    let tope_pila = TOPE - azar(con_azar, AZAR_PILA)? * PAGINA;
    let hueco = limites[limite::PILA].0.clamp(128 << 20, FIN / 6 * 5) & !(PAGINA - 1);
    let base = tope_pila - hueco - GUARDA_PILA;
    // Alineada: `FIN` no es múltiplo de seis páginas.
    let base = base.saturating_sub(azar(con_azar, AZAR_MAPEOS)? * PAGINA).max(FIN / 6) & !(PAGINA - 1);
    m.zonas.tomar().fijar_base(base);

    // El programa: donde dice, a dos tercios si es independiente, y con los
    // demás mapeos si él mismo es un intérprete.
    let (primera, fin, alineacion) = elf.extension();
    let lejos = (FIN / 3 * 2 & !(PAGINA - 1)) + azar(con_azar, AZAR_MAPEOS)? * PAGINA;
    let colocar = |primera: u64, fin: u64, alineacion: u64| -> Res<u64> {
        let largo = (fin - primera).checked_add(alineacion).ok_or(Errno::ENOMEM)?;
        let dir = m.zonas.tomar().hueco(largo, None)?;
        // El salto conserva la alineación de todos los segmentos.
        Ok(dir.next_multiple_of(alineacion) + primera % alineacion - primera)
    };
    let salto = if !elf.independiente {
        if primera < MINIMA {
            return Err(Errno::EPERM);
        }
        0
    } else if interprete.is_some() {
        (lejos & !(alineacion - 1)).checked_sub(primera & !(alineacion - 1)).ok_or(Errno::ENOEXEC)?
    } else {
        colocar(primera, fin, alineacion)?
    };
    if salto.checked_add(fin).is_none_or(|f| f > TOPE) {
        return Err(Errno::ENOMEM);
    }
    elf.mapear(h, &m, &p, salto)?;
    let entrada_programa = salto.wrapping_add(elf.entrada);
    let (entrada, base_interprete) = match &interprete {
        None => (entrada_programa, 0),
        Some((i, e)) => {
            let (primera, fin, alineacion) = e.extension();
            let salto = if e.independiente { colocar(primera, fin, alineacion)? } else { 0 };
            if salto.checked_add(fin).is_none_or(|f| f > TOPE) || salto + primera < MINIMA {
                return Err(ELIBBAD);
            }
            e.mapear(h, &m, i, salto)?;
            (salto.wrapping_add(e.entrada), salto)
        }
    };
    if usuario::tramo(entrada).is_none() {
        return Err(Errno::EINVAL);
    }

    // El montículo, tras el programa; tras un intérprete chocaría con los mapeos.
    let monticulo = if elf.independiente && interprete.is_none() { lejos } else { salto + fin };
    let monticulo = monticulo.next_multiple_of(PAGINA) + azar(con_azar, AZAR_MONTICULO / PAGINA)? * PAGINA;
    {
        let mut zonas = m.zonas.tomar();
        (zonas.monticulo_inicio, zonas.monticulo_fin) = (monticulo, monticulo);
    }
    let con_desfase = h.datos.espacios.tomar().tiempo_hijos.is_some();
    let sysinfo = vdso::mapear(&m, con_desfase).ok();

    let visto = |cual, id| u64::from(id_visto(nuevas.espacio.as_ref(), cual, id));
    let mut auxiliar: Vec<(u64, u64)> = Vec::with_capacity(24);
    if let Some(v) = sysinfo {
        auxiliar.push((33, v));
    }
    auxiliar.extend([
        (51, senales::tamano_marco() as u64),
        (16, capacidades_procesador()),
        (6, PAGINA),
        (17, 100),
        (3, elf.cabeceras(salto)),
        (4, 56),
        (5, elf.segmentos.len() as u64),
        (7, base_interprete),
        (8, 0),
        (9, entrada_programa),
        (11, visto(Id::Uid, nuevas.uid)),
        (12, visto(Id::Uid, nuevas.euid)),
        (13, visto(Id::Gid, nuevas.gid)),
        (14, visto(Id::Gid, nuevas.egid)),
        (23, u64::from(seguro)),
        // Nada que un programa pueda usar sin CPUID (`FSGSBASE` está apagado).
        (26, 0),
        (27, rseq::TAMANO),
        (28, rseq::ALINEACION),
    ]);
    let permisos_pila = match elf.segmentos.iter().find(|s| s.tipo == PT_PILA) {
        Some(s) if s.banderas & 1 != 0 => prot::TODO,
        _ => prot::LEER | prot::ESCRIBIR,
    };
    let pila = Pila {
        tope: tope_pila,
        permisos: permisos_pila,
        limite: limites[limite::PILA].0,
        con_azar,
    };
    let (sp, auxv) = pila.armar(h, &m, &nombre, &argumentos, &entorno, auxiliar)?;

    let corto = nombre.rsplit(|c| *c == b'/').next().unwrap_or(&[]);
    Ok(Imagen {
        memoria: m,
        entrada,
        pila: sp,
        credenciales: nuevas,
        seguro,
        ejecutable: String::from_utf8_lossy(&p.lugar.ruta).into_owned(),
        nombre: corto_de(corto),
        argumentos: juntar(&argumentos),
        entorno: juntar(&entorno),
        auxv,
    })
}

/// Hasta 15 bytes, sin partir una letra.
fn corto_de(n: &[u8]) -> String {
    let mut s = String::new();
    for c in String::from_utf8_lossy(n).chars() {
        if s.len() + c.len_utf8() > 15 {
            break;
        }
        s.push(c);
    }
    s
}

/// Las cadenas seguidas, cada una con su cero.
fn juntar(v: &[Vec<u8>]) -> Vec<u8> {
    let mut r = Vec::with_capacity(v.iter().map(|x| x.len() + 1).sum());
    for x in v {
        r.extend_from_slice(x);
        r.push(0);
    }
    r
}

/// La pila con que empieza un programa.
struct Pila {
    tope: u64,
    permisos: u32,
    limite: u64,
    con_azar: bool,
}

impl Pila {
    /// La mapea y la escribe. Devuelve dónde queda `rsp` y los bytes del
    /// vector auxiliar.
    fn armar(
        &self,
        h: &Hilo,
        m: &EspacioLinux,
        nombre: &[u8],
        argumentos: &[Vec<u8>],
        entorno: &[Vec<u8>],
        mut auxiliar: Vec<(u64, u64)>,
    ) -> Res<(u64, Vec<u8>)> {
        // De arriba abajo: 8 ceros, el nombre, el entorno, los argumentos.
        let cadenas: u64 = argumentos.iter().chain(entorno).map(|x| x.len() as u64 + 1).sum::<u64>() + nombre.len() as u64 + 1;
        let punteros = (argumentos.len() + entorno.len()) as u64 * 8;
        let tope = (self.limite / 4).clamp(MINIMO_ARGUMENTOS, MAXIMO_ARGUMENTOS);
        if cadenas + punteros > tope || argumentos.iter().chain(entorno).any(|x| x.len() >= MAXIMO_CADENA) {
            return Err(Errno::E2BIG);
        }
        let inicio_cadenas = self.tope - 8 - cadenas;
        let mut texto = juntar(argumentos);
        let inicio_entorno = inicio_cadenas + texto.len() as u64;
        texto.extend(juntar(entorno));
        let donde_nombre = inicio_cadenas + texto.len() as u64;
        texto.extend_from_slice(nombre);

        // Debajo, el procesador y 16 bytes al azar.
        let mut azaroso = [0u8; 16];
        nv::llamada::azar_obtener(&mut azaroso)?;
        let abajo = (inicio_cadenas - azar(self.con_azar, 8192)?) & !15;
        let (donde_azar, donde_procesador) = (abajo - 16, abajo - 32);
        auxiliar.extend([(25, donde_azar), (31, donde_nombre), (15, donde_procesador), (0, 0)]);

        let mut tabla: Vec<u64> = Vec::with_capacity(argumentos.len() + entorno.len() + 2 * auxiliar.len() + 3);
        tabla.push(argumentos.len() as u64);
        for (lista, mut dir) in [(argumentos, inicio_cadenas), (entorno, inicio_entorno)] {
            for x in lista {
                tabla.push(dir);
                dir += x.len() as u64 + 1;
            }
            tabla.push(0);
        }
        let desde_auxiliar = tabla.len();
        tabla.extend(auxiliar.iter().flat_map(|(a, b)| [*a, *b]));
        let sp = (donde_procesador - 8 * tabla.len() as u64) & !15;
        let bytes: Vec<u8> = tabla.iter().flat_map(|v| v.to_le_bytes()).collect();

        let abajo = (sp - PILA_INICIAL) & !(PAGINA - 1);
        let banderas = mapa::PRIVADO | mapa::ANONIMO | mapa::FIJO | mapa::CRECE_ABAJO;
        let mut q = Pedido::nuevo(abajo, self.tope - abajo, self.permisos, banderas);
        q.nombre = Some(Arc::from("[stack]"));
        m.mapear_pedido(h, &q)?;
        let partes: [(u64, &[u8]); 4] =
            [(sp, &bytes), (donde_procesador, b"x86_64"), (donde_azar, &azaroso), (inicio_cadenas, &texto)];
        for (dir, b) in partes {
            if m.escribir_ajena(dir, b, true) != b.len() {
                return Err(Errno::ENOMEM);
            }
        }
        Ok((sp, bytes[desde_auxiliar * 8..].to_vec()))
    }
}

// ---------------------------------------------------------------------------
// Tomar el programa nuevo
// ---------------------------------------------------------------------------

/// `h` pasa a ser el programa de `i`. Ya no puede fallar. Su memoria nueva
/// queda contada (`entrar`) por quien llama.
pub fn vestir(h: &Arc<Hilo>, i: Imagen) {
    {
        // SEGURIDAD: en el propio hilo, o en quien lo crea sin arrancarlo.
        let p = unsafe { h.propio() };
        p.huesped = EstadoHuesped::default();
        p.huesped.registros.rip = i.entrada;
        p.huesped.registros.rsp = i.pila;
        // IF y el bit que siempre es 1.
        p.huesped.registros.rflags = 0x202;
        p.llamada = -1;
        p.mascara_guardada = None;
    }
    *h.memoria.tomar() = i.memoria;
    *h.credenciales.tomar() = i.credenciales;
    // Su memoria ya se armó para esa hora (`preparar`).
    let _ = h.datos.espacios.tomar().entrar_en_tiempo();
    *h.nombre.tomar() = i.nombre;
    *h.rseq.tomar() = None;
    *h.reinicio.tomar() = None;
    *h.datos.desvio.tomar() = None;
    prctl::vigilar(h);
    let p = &h.proceso;
    *p.ejecutable.tomar() = i.ejecutable;
    *p.argumentos.tomar() = i.argumentos;
    *p.entorno.tomar() = i.entorno;
    *p.auxv.tomar() = i.auxv;
    if i.seguro {
        p.personalidad.fetch_and(!INSEGURAS, Ordering::Relaxed);
        p.senal_muerte_padre.store(0, Ordering::SeqCst);
    }
    p.volcable.store(u32::from(!i.seguro), Ordering::Relaxed);
    p.senal_salida.store(num::CHLD, Ordering::SeqCst);
}

/// El hilo que queda con el número del proceso: el mismo, si es el principal.
fn volverse_principal(h: &Arc<Hilo>) -> Arc<Hilo> {
    let p = &h.proceso;
    if h.tid == p.pid {
        return h.clone();
    }
    let senales = {
        let mut s = h.senales.tomar();
        SenalesHilo { mascara: s.mascara, pendientes: core::mem::take(&mut s.pendientes), ..SenalesHilo::default() }
    };
    let nombre = h.nombre.tomar().clone();
    let nuevo = Hilo::nuevo(hilo::Partes {
        tid: p.pid,
        proceso: p.clone(),
        estado: EstadoHuesped::default(),
        memoria: h.memoria(),
        descriptores: h.descriptores(),
        rutas: h.rutas(),
        credenciales: h.credenciales(),
        nombre,
        senales,
        nice: h.nice.load(Ordering::Relaxed),
    });
    super::planificacion::heredar(h, &nuevo);
    let depuracion = core::mem::take(&mut *h.depuracion.tomar());
    *nuevo.depuracion.tomar() = depuracion;
    let filtros = h.datos.filtros.tomar().clone();
    *nuevo.datos.filtros.tomar() = filtros;
    landlock::heredar(h, &nuevo);
    let espacios = h.datos.espacios.tomar().clone();
    *nuevo.datos.espacios.tomar() = espacios;
    nuevo.datos.holgura.store(h.datos.holgura.load(Ordering::Relaxed), Ordering::Relaxed);
    *p.hilos.tomar() = alloc::vec![nuevo.clone()];
    TABLA.quitar_hilo(h.tid);
    if let Some(e) = &p.espacio {
        e.olvidar(h.tid);
    }
    TABLA.agregar_hilo(&nuevo);
    if h.debe_morir() || p.saliendo.tomar().is_some() {
        // Lo mandaron terminar mientras cambiaba de nombre.
        nuevo.morir.store(true, Ordering::SeqCst);
    }
    nuevo.mirar.store(true, Ordering::SeqCst);
    // Lo que tenía prestado se suelta: el nuevo lleva su propia copia.
    let vacia = crate::descriptores::Tabla::nueva();
    *h.descriptores.tomar() = vacia;
    nuevo
}

/// Cambia el programa de `h` por `i`: el punto sin retorno.
fn confirmar(h: &Arc<Hilo>, i: Imagen) -> Res {
    fin::quedarse_solo(h)?;
    let p = &h.proceso;
    let tid_anterior = h.tid;
    // Con la memoria vieja todavía puesta.
    futex::al_soltar_memoria(h);
    let vieja = h.memoria();
    fin::guardar_tiempos(h);
    let nuevo = volverse_principal(h);
    i.memoria.entrar();
    // Una tabla compartida (`CLONE_FILES`) sigue siendo de los otros.
    fin::separar_descriptores(&nuevo);
    nuevo.descriptores().al_ejecutar(&nuevo);
    senales::al_ejecutar(&nuevo);
    vestir(&nuevo, i);
    vieja.salir();
    drop(vieja);
    p.ejecuto.store(true, Ordering::SeqCst);
    ptrace::al_ejecutar(&nuevo, tid_anterior);
    // Quien hizo `vfork` recupera su memoria.
    h.datos.solto_memoria.store(true, Ordering::SeqCst);
    p.cambio.despertar(ev::TODOS);
    *p.datos.relevo.tomar() = Some(nuevo);
    p.datos.ejecutando.store(false, Ordering::SeqCst);
    Err(RELEVO)
}

/// Lo último del hilo del núcleo viejo: arranca el que sigue. Desde ahí no
/// vuelve a tocar a `h`.
pub fn relevar(h: Arc<Hilo>) {
    if let Err(e) = bucle::arrancar(&h, Comienzo { primero: true, ..Comienzo::default() }) {
        // El programa viejo ya no existe: solo queda terminar.
        let programa = h.proceso.ejecutable.tomar().clone();
        nv::eprintln!("linux: no se pudo arrancar {} (proceso {}): {}", programa, h.proceso.pid, e.nombre());
        fin::terminar_proceso(&h, num::KILL);
        fin::salir_hilo(&h);
    }
}

// ---------------------------------------------------------------------------
// Las llamadas
// ---------------------------------------------------------------------------

/// Una lista de punteros a cadenas que acaba en 0.
fn leer_cadenas(dir: u64, queda: &mut u64) -> Res<Vec<Vec<u8>>> {
    let mut v: Vec<Vec<u8>> = Vec::new();
    if dir == 0 {
        return Ok(v);
    }
    loop {
        let donde = dir.checked_add(v.len() as u64 * 8).ok_or(Errno::EFAULT)?;
        let cadena = usuario::leer::<u64>(donde)?;
        if cadena == 0 {
            return Ok(v);
        }
        let texto = usuario::leer_cadena(cadena, MAXIMO_CADENA - 1, Errno::E2BIG)?;
        *queda = queda.checked_sub(texto.len() as u64 + 9).ok_or(Errno::E2BIG)?;
        v.try_reserve(1).map_err(|_| Errno::ENOMEM)?;
        v.push(texto);
    }
}

fn ejecutar(h: &Arc<Hilo>, origen: Origen<'_>, argv: u64, envp: u64) -> Res {
    // Lo exacto lo decide `Pila::armar`; esto evita leer sin fin.
    let mut queda = MAXIMO_ARGUMENTOS;
    let argumentos = leer_cadenas(argv, &mut queda)?;
    let entorno = leer_cadenas(envp, &mut queda)?;
    let imagen = preparar(h, origen, argumentos, entorno, None)?;
    confirmar(h, imagen)
}

pub fn execve(h: &Arc<Hilo>, ruta: u64, argv: u64, envp: u64) -> Res {
    let ruta = usuario::leer_ruta(ruta)?;
    if ruta.is_empty() {
        return Err(Errno::ENOENT);
    }
    ejecutar(h, Origen::ruta(&ruta), argv, envp)
}

/// `execveat(dirfd, ruta, argv, envp, banderas)`.
pub fn execveat(h: &Arc<Hilo>, a: &[u64; 6]) -> Res {
    const RUTA_VACIA: u64 = 0x1000;
    const SIN_SEGUIR: u64 = 0x100;
    if a[4] & !(RUTA_VACIA | SIN_SEGUIR) != 0 {
        return Err(Errno::EINVAL);
    }
    let ruta = usuario::leer_ruta(a[1])?;
    let vacia = a[4] & RUTA_VACIA != 0;
    if ruta.is_empty() && !vacia {
        return Err(Errno::ENOENT);
    }
    let dirfd = a[0] as i32;
    let opciones = Opciones { sin_seguir_ultimo: a[4] & SIN_SEGUIR != 0, vacia, ..Opciones::default() };
    let relativa = ruta.first() != Some(&b'/');
    let se_cierra = relativa && dirfd != ACTUAL && h.descriptores().descriptor(dirfd)?.cerrar_al_ejecutar;
    ejecutar(h, Origen { dirfd, ruta: &ruta, opciones, se_cierra }, a[2], a[3])
}
