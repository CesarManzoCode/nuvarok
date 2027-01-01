//! Llamadas de memoria y lo que otras partes piden de ella.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::Ordering;

use biblioteca::Memoria;
use biblioteca::interfaz::OperacionMemoria;

use super::zonas::{Fuente, MAYOR_OBJETO, MINIMA, Objeto, PAGINA, TOPE, Zona, Zonas, clase, prot};
use super::{ClaveFutex, EspacioLinux, error_de, permisos_zona};
use crate::archivo::{Abierto, Mapeable};
use crate::despacho::Args;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};
use crate::sistema::limite;
use crate::usuario::{self, FIN};

/// `MAP_*` de x86_64.
pub mod mapa {
    pub const COMPARTIDO: u32 = 0x01;
    pub const PRIVADO: u32 = 0x02;
    pub const COMPARTIDO_VALIDADO: u32 = 0x03;
    pub const TIPO: u32 = 0x0F;
    pub const FIJO: u32 = 0x10;
    pub const ANONIMO: u32 = 0x20;
    pub const BAJO_2G: u32 = 0x40;
    pub const CRECE_ABAJO: u32 = 0x100;
    pub const FIJADO: u32 = 0x2000;
    pub const SIN_RESERVA: u32 = 0x4000;
    pub const LLENAR: u32 = 0x8000;
    pub const SIN_ESPERAR: u32 = 0x1_0000;
    pub const PAGINAS_GRANDES: u32 = 0x4_0000;
    pub const SINCRONO: u32 = 0x8_0000;
    pub const FIJO_SIN_REEMPLAZAR: u32 = 0x10_0000;
    /// Las que Linux conoce y no cambian nada (DENYWRITE, EXECUTABLE, STACK, UNINITIALIZED).
    pub const SIN_EFECTO: u32 = 0x800 | 0x1000 | 0x2_0000 | 0x400_0000;
    pub const CONOCIDAS: u32 = TIPO
        | FIJO
        | ANONIMO
        | BAJO_2G
        | CRECE_ABAJO
        | FIJADO
        | SIN_RESERVA
        | LLENAR
        | SIN_ESPERAR
        | PAGINAS_GRANDES
        | SINCRONO
        | FIJO_SIN_REEMPLAZAR
        | SIN_EFECTO;
}

/// Zonas de un programa, como dice `/proc/sys/vm/max_map_count`.
const MAXIMO_ZONAS: usize = 1_048_576;
/// Capacidad `CAP_IPC_LOCK`.
const PUEDE_FIJAR: u32 = 14;
/// `READ_IMPLIES_EXEC` y `ADDR_NO_RANDOMIZE` de `personality`.
const LEER_ES_EJECUTAR: u64 = 0x040_0000;

/// `largo` redondeado a páginas.
fn a_paginas(largo: u64) -> Option<u64> {
    largo.checked_next_multiple_of(PAGINA)
}

/// Rango de una llamada: `dir` alineada, `largo` redondeado, antes de `FIN`.
/// Devuelve su fin. Puede pasar por el hueco de la personalidad, donde no hay
/// zonas: quien va a poner una pregunta además `usuario::cabe`.
fn rango(dir: u64, largo: u64, fuera: Errno) -> Res<u64> {
    if dir % PAGINA != 0 {
        return Err(Errno::EINVAL);
    }
    let fin = a_paginas(largo).and_then(|l| dir.checked_add(l)).ok_or(fuera)?;
    if fin > FIN { Err(fuera) } else { Ok(fin) }
}

pub fn atender(h: &Hilo, n: u64, a: &Args) -> Res {
    let r = repartir(h, n, a);
    h.memoria().soltar_archivos();
    r
}

fn repartir(h: &Hilo, n: u64, a: &Args) -> Res {
    let m = h.memoria();
    match n {
        9 => {
            let banderas = a[3] as u32;
            let archivo = if banderas & mapa::ANONIMO == 0 { Some(h.descriptores().obtener(a[4] as i32)?) } else { None };
            if a[5] % PAGINA != 0 {
                return Err(Errno::EINVAL);
            }
            mapear(h, a[0], a[1], a[2] as u32, banderas, archivo.as_ref().map(|f| (f, a[5]))).map(|d| d as i64)
        }
        10 => proteger(h, &m, a[0], a[1], a[2] as u32),
        11 => {
            if a[1] == 0 {
                return Err(Errno::EINVAL);
            }
            rango(a[0], a[1], Errno::EINVAL)?;
            m.desmapear(a[0], a[1])?;
            crate::eventos::al_desmapear(&m, a[0], a[1].next_multiple_of(PAGINA));
            Ok(0)
        }
        12 => Ok(monticulo(h, &m, a[0]) as i64),
        25 => remapear(h, &m, a).map(|d| d as i64),
        26 => sincronizar(h, &m, a[0], a[1], a[2] as u32),
        27 => presentes(&m, a[0], a[1], a[2]),
        28 => aconsejar(h, &m, a[0], a[1], a[2] as i32),
        149 => fijar(h, &m, a[0], a[1], false),
        325 => match a[2] {
            0 | 1 => fijar(h, &m, a[0], a[1], a[2] == 1),
            _ => Err(Errno::EINVAL),
        },
        150 => soltar_fijadas(&m, a[0], a[1]),
        151 => fijar_todo(h, &m, a[0] as u32),
        152 => {
            m.zonas.tomar().fijar_nuevas = false;
            soltar_fijadas(&m, 0, FIN)
        }
        216 => reordenar(&m, a),
        310 | 311 => entre_procesos(h, a, n == 311),
        // Memoria protegida por clave: el procesador puede no tenerla, y así
        // contesta un Linux sin ella.
        329 => {
            if a[3] as i32 != -1 {
                return Err(Errno::EINVAL);
            }
            proteger(h, &m, a[0], a[1], a[2] as u32)
        }
        330 => Err(if a[0] != 0 || a[1] & !3 != 0 { Errno::EINVAL } else { Errno::ENOSPC }),
        331 => Err(Errno::EINVAL),
        324 => barreras(h, &m, a[0] as u32, a[1] as u32),
        440 => aconsejar_a_otro(h, a),
        448 => recuperar_de(h, a),
        // Pila sombra de usuario apagada.
        453 => Err(Errno::EOPNOTSUPP),
        462 => sellar(&m, a[0], a[1], a[2]),
        // Nodos de memoria (un Linux sin NUMA), userfaultfd y memfd_secret.
        _ => Err(Errno::ENOSYS),
    }
}

// ---------------------------------------------------------------------------
// mmap
// ---------------------------------------------------------------------------

/// `mmap`: `proteccion` y `banderas` como las de Linux.
#[allow(clippy::too_many_arguments)]
pub fn mapear(
    h: &Hilo,
    direccion: u64,
    largo: u64,
    proteccion: u32,
    banderas: u32,
    archivo: Option<(&Arc<Abierto>, u64)>,
) -> Res<u64> {
    let m = h.memoria();
    let mut p = Pedido::nuevo(direccion, largo, proteccion, banderas);
    p.archivo = archivo;
    if h.proceso.personalidad.load(Ordering::Relaxed) & LEER_ES_EJECUTAR != 0 && proteccion & prot::LEER != 0 {
        p.permisos |= prot::EJECUTAR;
    }
    if p.permisos & (prot::ESCRIBIR | prot::EJECUTAR) == prot::ESCRIBIR | prot::EJECUTAR && gana_prohibido(&m) {
        return Err(Errno::EACCES);
    }
    let limites = h.proceso.limites.tomar().0;
    p.limite_espacio = limites[limite::ESPACIO].0;
    p.limite_datos = limites[limite::DATOS].0;
    p.limite_fijado = if h.credenciales().puede(PUEDE_FIJAR) { u64::MAX } else { limites[limite::FIJADA].0 };
    let d = m.mapear_pedido(h, &p)?;
    if banderas & mapa::FIJO != 0 {
        // Lo que hubiera ahí ya no está.
        crate::eventos::al_desmapear(&m, d, largo.next_multiple_of(PAGINA));
    }
    Ok(d)
}

/// `PR_SET_MDWE`.
fn gana_prohibido(m: &EspacioLinux) -> bool {
    m.sin_ganar_ejecucion.load(Ordering::Relaxed) & 1 != 0
}

/// Lo que se le pide a `mapear_pedido`.
pub struct Pedido<'a> {
    pub direccion: u64,
    pub largo: u64,
    pub permisos: u32,
    pub banderas: u32,
    pub archivo: Option<(&'a Arc<Abierto>, u64)>,
    /// El de `archivo`, si otra zona ya lo mapeó: no se le vuelve a pedir.
    pub objeto: Option<Arc<Objeto>>,
    pub nombre: Option<Arc<str>>,
    pub limite_espacio: u64,
    pub limite_datos: u64,
    pub limite_fijado: u64,
}

impl Pedido<'_> {
    pub fn nuevo(direccion: u64, largo: u64, permisos: u32, banderas: u32) -> Self {
        Pedido {
            direccion,
            largo,
            permisos: permisos & prot::TODO,
            banderas,
            archivo: None,
            objeto: None,
            nombre: None,
            limite_espacio: u64::MAX,
            limite_datos: u64::MAX,
            limite_fijado: u64::MAX,
        }
    }
}

/// De qué se hace una zona nueva.
enum Fondo {
    Anonima,
    Objeto { objeto: Arc<Objeto>, desplazamiento: u64, propia: bool, fuente: Option<Fuente> },
}

impl EspacioLinux {
    /// El `mmap` de verdad, en este espacio aunque no sea el del hilo (`exec`
    /// arma el del programa nuevo antes de entrar en él).
    pub fn mapear_pedido(&self, h: &Hilo, p: &Pedido<'_>) -> Res<u64> {
        let b = p.banderas;
        let compartida = match b & mapa::TIPO {
            mapa::COMPARTIDO => true,
            mapa::COMPARTIDO_VALIDADO => {
                if b & !mapa::CONOCIDAS != 0 || b & mapa::SINCRONO != 0 {
                    return Err(Errno::EOPNOTSUPP);
                }
                true
            }
            mapa::PRIVADO => false,
            _ => return Err(Errno::EINVAL),
        };
        if p.largo == 0 {
            return Err(Errno::EINVAL);
        }
        let largo = a_paginas(p.largo).filter(|l| *l <= TOPE - MINIMA).ok_or(Errno::ENOMEM)?;
        if b & mapa::PAGINAS_GRANDES != 0 {
            return Err(Errno::ENOMEM);
        }
        if compartida && b & mapa::CRECE_ABAJO != 0 {
            return Err(Errno::EINVAL);
        }
        let mut maximos = prot::TODO;
        let mut nombre = p.nombre.clone();
        let fondo = match p.archivo {
            None if compartida => {
                nombre.get_or_insert_with(|| Arc::from("/dev/zero (deleted)"));
                Fondo::Objeto { objeto: Objeto::anonimo(largo)?, desplazamiento: 0, propia: false, fuente: None }
            }
            None => Fondo::Anonima,
            Some((abierto, desplazamiento)) => {
                desplazamiento.checked_add(largo).filter(|f| *f <= i64::MAX as u64).ok_or(Errno::EOVERFLOW)?;
                if !abierto.puede_leer() || compartida && p.permisos & prot::ESCRIBIR != 0 && !abierto.puede_escribir() {
                    return Err(Errno::EACCES);
                }
                if sin_ejecutar(abierto) {
                    if p.permisos & prot::EJECUTAR != 0 {
                        return Err(Errno::EPERM);
                    }
                    maximos &= !prot::EJECUTAR;
                }
                if compartida && !abierto.puede_escribir() {
                    maximos &= !prot::ESCRIBIR;
                }
                let del_archivo = match &p.objeto {
                    Some(o) => Some(o.clone()),
                    None => match abierto.archivo.mapear(h, compartida && abierto.puede_escribir())? {
                        Mapeable::Anonima => None,
                        Mapeable::Memoria { memoria, .. } => Some(Objeto::de(memoria, None)?),
                    },
                };
                match del_archivo {
                    None if compartida => {
                        Fondo::Objeto { objeto: Objeto::anonimo(largo)?, desplazamiento: 0, propia: false, fuente: None }
                    }
                    None => Fondo::Anonima,
                    Some(objeto) => {
                        let fuente = Some(Fuente { abierto: abierto.clone(), objeto: objeto.clone(), desplazamiento });
                        Fondo::Objeto { objeto, desplazamiento, propia: false, fuente }
                    }
                }
            }
        };

        let mut zonas = self.zonas.tomar();
        let (direccion, reemplaza) = self.elegir(&mut zonas, p.direccion, largo, b)?;
        let fin = direccion + largo;
        let ya = if reemplaza { zonas.en(direccion, fin).map(|z| z.fin.min(fin) - z.inicio.max(direccion)).sum() } else { 0 };
        if zonas.cuantas() >= MAXIMO_ZONAS || (zonas.total - ya).saturating_add(largo) > p.limite_espacio {
            return Err(Errno::ENOMEM);
        }
        if !compartida && p.permisos & prot::ESCRIBIR != 0 && zonas.datos.saturating_add(largo) > p.limite_datos {
            return Err(Errno::ENOMEM);
        }
        let fijada = b & mapa::FIJADO != 0 || zonas.fijar_nuevas;
        if fijada && zonas.fijados.saturating_add(largo) > p.limite_fijado {
            return Err(Errno::EAGAIN);
        }
        if reemplaza {
            self.vaciar_rango(&mut zonas, direccion, fin)?;
        }
        let mut c = 0;
        for (si, bit) in [
            (compartida, clase::COMPARTIDA),
            (b & mapa::CRECE_ABAJO != 0, clase::CRECE),
            (b & mapa::SIN_RESERVA != 0, clase::SIN_RESERVA),
            (fijada, clase::FIJADA),
        ] {
            if si {
                c |= bit;
            }
        }
        let (objeto, desplazamiento, propia, fuente) = match fondo {
            Fondo::Anonima => {
                // Más de lo que cabe en un objeto: lo de abajo, en zonas aparte.
                let mut a = direccion;
                while fin - a > MAYOR_OBJETO {
                    let molde = (p.permisos, maximos, c, nombre.clone());
                    if let Err(e) = self.poner_anonima(&mut zonas, a, a + MAYOR_OBJETO, molde) {
                        self.vaciar_rango(&mut zonas, direccion, a)?;
                        return Err(e);
                    }
                    a += MAYOR_OBJETO;
                }
                if let Err(e) = self.poner_anonima(&mut zonas, a, fin, (p.permisos, maximos, c, nombre)) {
                    self.vaciar_rango(&mut zonas, direccion, a)?;
                    return Err(e);
                }
                drop(zonas);
                self.tras_mapear(direccion, fin, fijada, b);
                return Ok(direccion);
            }
            Fondo::Objeto { objeto, desplazamiento, propia, fuente } => (objeto, desplazamiento, propia, fuente),
        };
        let z = Zona {
            inicio: direccion,
            fin,
            permisos: p.permisos,
            maximos,
            clase: c,
            objeto,
            desplazamiento,
            propia,
            fuente,
            nombre,
            trozos: 1,
        };
        let se_escribe = z.privada() && !z.propia && z.permisos & prot::ESCRIBIR != 0 && self.con_objeto(&z) != 0;
        self.mapear_nucleo(&z)?;
        self.agregar(&mut zonas, z);
        if se_escribe {
            // Casi siempre se va a escribir: la copia se hace ya. Sin memoria
            // para ella, el mapeo no queda.
            let inicio = zonas.buscar(direccion).map_or(direccion, |z| z.inicio);
            if let Err(e) = self.hacer_propia(&mut zonas, inicio) {
                self.vaciar_rango(&mut zonas, direccion, fin)?;
                return Err(e);
            }
        }
        drop(zonas);
        self.tras_mapear(direccion, fin, fijada, b);
        Ok(direccion)
    }

    /// Lo que pide una zona recién puesta, ya sin el candado.
    fn tras_mapear(&self, a: u64, b: u64, fijada: bool, banderas: u32) {
        if fijada {
            self.fijar_paginas(a, b);
        } else if banderas & mapa::LLENAR != 0 && banderas & mapa::SIN_ESPERAR == 0 {
            self.llenar(a, b);
        }
    }

    /// Una zona anónima privada en `[a, b)`, que está libre.
    fn poner_anonima(
        &self,
        zonas: &mut Zonas,
        a: u64,
        b: u64,
        (permisos, maximos, clase, nombre): (u32, u32, u32, Option<Arc<str>>),
    ) -> Res<()> {
        let (objeto, desplazamiento) = self.objeto_anonimo(zonas, a, b)?;
        let z = Zona {
            inicio: a,
            fin: b,
            permisos,
            maximos,
            clase,
            objeto,
            desplazamiento,
            propia: true,
            fuente: None,
            nombre,
            trozos: 1,
        };
        self.mapear_nucleo(&z)?;
        self.agregar(zonas, z);
        Ok(())
    }

    /// Dónde queda un mapeo nuevo y si reemplaza lo que haya.
    fn elegir(&self, zonas: &mut Zonas, pedida: u64, largo: u64, banderas: u32) -> Res<(u64, bool)> {
        if banderas & (mapa::FIJO | mapa::FIJO_SIN_REEMPLAZAR) != 0 {
            let fin = rango(pedida, largo, Errno::ENOMEM)?;
            if pedida < MINIMA {
                return Err(Errno::EPERM);
            }
            if !usuario::cabe(pedida, fin) {
                return Err(Errno::ENOMEM);
            }
            if banderas & mapa::FIJO_SIN_REEMPLAZAR != 0 {
                return if zonas.libre(pedida, fin) { Ok((pedida, false)) } else { Err(Errno::EEXIST) };
            }
            if zonas.en(pedida, fin).any(|z| z.es(clase::SELLADA)) {
                return Err(Errno::EPERM);
            }
            return Ok((pedida, true));
        }
        if pedida != 0 {
            let d = (pedida & !(PAGINA - 1)).max(MINIMA);
            if let Some(f) = d.checked_add(largo).filter(|f| usuario::cabe(d, *f))
                && zonas.libre(d, f)
            {
                return Ok((d, false));
            }
        }
        let techo = (banderas & mapa::BAJO_2G != 0).then_some(1 << 31);
        zonas.hueco(largo, techo).map(|d| (d, false))
    }

    /// Objeto de una zona anónima privada: el de una vecina, si todavía sigue
    /// a las direcciones, o uno nuevo.
    fn objeto_anonimo(&self, zonas: &Zonas, inicio: u64, fin: u64) -> Res<(Arc<Objeto>, u64)> {
        let sirve = |z: &&Zona| z.anonima() && !z.objeto.movido();
        if let Some(z) = zonas.anterior(inicio).filter(|z| z.fin == inicio).filter(sirve) {
            let desde = z.desplazamiento + z.largo();
            if desde.saturating_add(fin - inicio) <= z.objeto.fin() {
                return Ok((z.objeto.clone(), desde));
            }
        }
        if let Some(z) = zonas.buscar(fin).filter(|z| z.inicio == fin).filter(sirve)
            && z.desplazamiento >= fin - inicio
        {
            return Ok((z.objeto.clone(), z.desplazamiento - (fin - inicio)));
        }
        Objeto::para_anonima(inicio, fin - inicio)
    }

    /// Quita todo lo de `[a, b)`.
    fn vaciar_rango(&self, zonas: &mut Zonas, a: u64, b: u64) -> Res<()> {
        let sacadas = zonas.sacar(a, b);
        if sacadas.is_empty() {
            return Ok(());
        }
        let r = self.quitar_nucleo(a, b);
        if r.is_err() {
            // El núcleo no pudo partir una región: nada cambió.
            for z in sacadas {
                zonas.agregar(z);
            }
            return r;
        }
        for z in sacadas {
            self.soltar(zonas, z);
        }
        Ok(())
    }

    fn llenar(&self, a: u64, b: u64) {
        if !usuario::cabe(a, b) {
            return;
        }
        // SEGURIDAD: confirmar solo llena páginas que se leen como cero o del archivo.
        // Es un consejo: si no alcanza la memoria, se llenan al tocarlas.
        let _ = unsafe { self.espacio.operar(OperacionMemoria::Confirmar, a, b - a) };
    }

    fn fijar_paginas(&self, a: u64, b: u64) {
        let zonas: Vec<Zona> = self.zonas.tomar().en(a, b).cloned().collect();
        for z in zonas {
            let (i, f) = (z.inicio.max(a), z.fin.min(b));
            let hay = z.objeto.fin().saturating_sub(z.en_objeto(i)).min(f - i);
            // Las de un archivo que solo se lee no se dejan fijar: el núcleo
            // las puede volver a traer.
            let _ = z.objeto.memoria.operar(OperacionMemoria::Bloquear, z.en_objeto(i), hay);
        }
    }

    /// Mapea `memoria` compartida (`shmat`). `direccion` 0 = donde quepa.
    pub fn mapear_memoria(&self, direccion: u64, memoria: &Arc<Memoria>, largo: u64, proteccion: u32, nombre: &str) -> Res<u64> {
        let largo = a_paginas(largo).filter(|l| *l != 0 && *l <= TOPE - MINIMA).ok_or(Errno::EINVAL)?;
        let objeto = Objeto::de(memoria.clone(), None)?;
        let mut zonas = self.zonas.tomar();
        let inicio = if direccion == 0 {
            zonas.hueco(largo, None)?
        } else {
            let fin = rango(direccion, largo, Errno::EINVAL)?;
            if direccion < MINIMA || !usuario::cabe(direccion, fin) || !zonas.libre(direccion, fin) {
                return Err(Errno::EINVAL);
            }
            direccion
        };
        let z = Zona {
            inicio,
            fin: inicio + largo,
            permisos: proteccion & prot::TODO,
            maximos: prot::TODO,
            clase: clase::COMPARTIDA,
            objeto,
            desplazamiento: 0,
            propia: false,
            fuente: None,
            nombre: Some(Arc::from(nombre)),
            trozos: 1,
        };
        self.mapear_nucleo(&z)?;
        zonas.agregar(z);
        Ok(inicio)
    }

    pub fn desmapear(&self, direccion: u64, largo: u64) -> Res<()> {
        let fin = rango(direccion, largo, Errno::EINVAL)?;
        let mut zonas = self.zonas.tomar();
        if zonas.en(direccion, fin).any(|z| z.es(clase::SELLADA)) {
            return Err(Errno::EPERM);
        }
        let r = self.vaciar_rango(&mut zonas, direccion, fin);
        drop(zonas);
        self.soltar_archivos();
        r
    }

    // --- Lo que otros miran de ella -----------------------------------------

    /// Dónde vive la palabra, para `futex`.
    pub fn clave_futex(&self, direccion: u64, privada: bool) -> Res<ClaveFutex> {
        if direccion % 4 != 0 {
            return Err(Errno::EINVAL);
        }
        usuario::comprobar(direccion, 4)?;
        let propia = ClaveFutex::Privada { espacio: self.id, direccion };
        if privada {
            return Ok(propia);
        }
        let zonas = self.zonas.tomar();
        let z = zonas.buscar(direccion).ok_or(Errno::EFAULT)?;
        if z.privada() {
            return Ok(propia);
        }
        Ok(ClaveFutex::Compartida { memoria: z.objeto.id, desplazamiento: z.en_objeto(direccion) })
    }

    /// Lee la memoria de otro programa (`ptrace`, `process_vm_readv`, `/proc/<pid>/mem`).
    pub fn leer_ajena(&self, direccion: u64, destino: &mut [u8]) -> usize {
        let mut hecho = 0;
        while hecho < destino.len() {
            let Some(dir) = direccion.checked_add(hecho as u64) else {
                break;
            };
            let Some(z) = self.zonas.tomar().buscar(dir).cloned() else {
                break;
            };
            let desde = z.en_objeto(dir);
            let n = (z.fin - dir).min(z.objeto.fin().saturating_sub(desde)).min((destino.len() - hecho) as u64) as usize;
            let parte = &mut destino[hecho..hecho + n];
            // Lo que falta para acabar la última página de un archivo es cero.
            let de_verdad = (z.objeto.tamano().saturating_sub(desde) as usize).min(n);
            parte[de_verdad..].fill(0);
            if n == 0 || z.objeto.memoria.leer(desde, &mut parte[..de_verdad]).is_err() {
                break;
            }
            hecho += n;
        }
        hecho
    }

    /// `forzar`: aunque la zona no se pueda escribir (`ptrace`).
    pub fn escribir_ajena(&self, direccion: u64, origen: &[u8], forzar: bool) -> usize {
        let mut hecho = 0;
        while hecho < origen.len() {
            let Some(dir) = direccion.checked_add(hecho as u64) else {
                break;
            };
            let z = {
                let mut zonas = self.zonas.tomar();
                let Some(z) = zonas.buscar(dir).cloned() else {
                    break;
                };
                // Lo compartido que no se puede escribir es de otros.
                if z.permisos & prot::ESCRIBIR == 0 && !(forzar && z.privada()) {
                    break;
                }
                if z.privada() && !z.propia {
                    if self.hacer_propia(&mut zonas, z.inicio).is_err() {
                        break;
                    }
                    continue;
                }
                z
            };
            let desde = z.en_objeto(dir);
            let n = (z.fin - dir).min(z.objeto.tamano().saturating_sub(desde)).min((origen.len() - hecho) as u64) as usize;
            if n == 0 || z.objeto.memoria.escribir(desde, &origen[hecho..hecho + n]).is_err() {
                break;
            }
            hecho += n;
        }
        hecho
    }

    /// Texto de `/proc/<pid>/maps`; con `detalle`, de `smaps`.
    pub fn mapas(&self, detalle: bool) -> String {
        let zonas: Vec<Zona> = self.zonas.tomar().todas().cloned().collect();
        // El archivo dice su aparato y su número a cualquiera de los que lo usan.
        let quien = if zonas.iter().any(|z| z.fuente.is_some()) { self.algun_hilo() } else { None };
        let mut ultimo: Option<(*const Abierto, u64, u64)> = None;
        let mut s = String::new();
        for z in &zonas {
            let (mut aparato, mut nodo, mut desde) = (0, 0, 0);
            let mut nombre = z.nombre.as_deref().map(String::from);
            if let Some(f) = &z.fuente {
                desde = f.desplazamiento;
                let cual = Arc::as_ptr(&f.abierto);
                (aparato, nodo) = match ultimo.filter(|u| u.0 == cual) {
                    Some(u) => (u.1, u.2),
                    None => {
                        let e = quien.as_ref().and_then(|h| f.abierto.archivo.estado(h).ok()).unwrap_or_default();
                        (e.aparato, e.nodo)
                    }
                };
                ultimo = Some((cual, aparato, nodo));
                nombre.get_or_insert_with(|| match f.abierto.lugar() {
                    Some(l) => String::from_utf8_lossy(&l.ruta).replace('\n', "\\012"),
                    None => f.abierto.archivo.nombre(),
                });
            }
            let letra = |bit, c| if z.permisos & bit != 0 { c } else { '-' };
            let mayor = aparato >> 8 & 0xfff | aparato >> 32 & !0xfff;
            let menor = aparato & 0xff | aparato >> 12 & 0xf_ff00;
            let mut renglon = String::new();
            // Escribir en una cadena no falla.
            let _ = write!(
                renglon,
                "{:08x}-{:08x} {}{}{}{} {:08x} {:02x}:{:02x} {} ",
                z.inicio,
                z.fin,
                letra(prot::LEER, 'r'),
                letra(prot::ESCRIBIR, 'w'),
                letra(prot::EJECUTAR, 'x'),
                if z.privada() { 'p' } else { 's' },
                desde,
                mayor,
                menor,
                nodo
            );
            match nombre {
                // El nombre empieza siempre en la misma columna.
                Some(n) => {
                    let _ = write!(s, "{renglon:<73}{n}");
                }
                None => s.push_str(&renglon),
            }
            s.push('\n');
            if detalle {
                self.detallar(z, &mut s);
            }
        }
        if !detalle {
            s.push_str("ffffffffff600000-ffffffffff601000 --xp 00000000 00:00 0                  [vsyscall]\n");
        }
        s
    }

    fn detallar(&self, z: &Zona, s: &mut String) {
        let k = z.largo() / 1024;
        let residente = self.residentes(z) / 1024;
        let (privado, compartido) = if z.privada() && z.propia { (residente, 0) } else { (0, residente) };
        let anonimo = if z.propia { residente } else { 0 };
        let fijado = if z.es(clase::FIJADA) { residente } else { 0 };
        let campos: [(&str, u64); 23] = [
            ("Size", k),
            ("KernelPageSize", 4),
            ("MMUPageSize", 4),
            ("Rss", residente),
            ("Pss", residente),
            ("Pss_Dirty", privado),
            ("Shared_Clean", compartido),
            ("Shared_Dirty", 0),
            ("Private_Clean", 0),
            ("Private_Dirty", privado),
            ("Referenced", residente),
            ("Anonymous", anonimo),
            ("KSM", 0),
            ("LazyFree", 0),
            ("AnonHugePages", 0),
            ("ShmemPmdMapped", 0),
            ("FilePmdMapped", 0),
            ("Shared_Hugetlb", 0),
            ("Private_Hugetlb", 0),
            ("Swap", 0),
            ("SwapPss", 0),
            ("Locked", fijado),
            ("THPeligible", u64::MAX),
        ];
        for (nombre, valor) in campos {
            let _ = if valor == u64::MAX {
                writeln!(s, "{:<16}{:>8}", "THPeligible:", 0)
            } else {
                let titulo = alloc::format!("{nombre}:");
                writeln!(s, "{titulo:<16}{valor:>8} kB")
            };
        }
        s.push_str("VmFlags:");
        for (si, letras) in [
            (z.permisos & prot::LEER != 0, " rd"),
            (z.permisos & prot::ESCRIBIR != 0, " wr"),
            (z.permisos & prot::EJECUTAR != 0, " ex"),
            (!z.privada(), " sh"),
            (true, " mr"),
            (z.maximos & prot::ESCRIBIR != 0, " mw"),
            (z.maximos & prot::EJECUTAR != 0, " me"),
            (!z.privada(), " ms"),
            (z.es(clase::CRECE), " gd"),
            (z.es(clase::FIJADA), " lo"),
            (z.es(clase::SIN_HEREDAR), " dc"),
            (z.es(clase::VACIA_AL_HEREDAR), " wf"),
            (z.es(clase::SIN_RESERVA), " nr"),
            (z.es(clase::SIN_VOLCAR), " dd"),
            (z.es(clase::SELLADA), " sl"),
        ] {
            if si {
                s.push_str(letras);
            }
        }
        s.push_str(" \n");
    }

    /// Bytes de la zona que están en la memoria de la máquina.
    fn residentes(&self, z: &Zona) -> u64 {
        self.espacio.residentes(z.inicio, z.largo()).unwrap_or(0).min(z.largo())
    }

    /// Las entradas de `/proc/<pid>/pagemap` desde la página `primera`: si está
    /// en memoria (bit 63) y si es de un archivo o compartida (bit 61). El
    /// marco va en 0, como Linux a quien no puede verlo.
    pub fn paginas(&self, primera: u64, destino: &mut [u64]) {
        destino.fill(0);
        let desde = primera.saturating_mul(PAGINA);
        let hasta = desde.saturating_add(destino.len() as u64 * PAGINA);
        let zonas: Vec<Zona> =
            self.zonas.tomar().todas().filter(|z| z.inicio < hasta && z.fin > desde).cloned().collect();
        for z in &zonas {
            let (a, b) = (z.inicio.max(desde), z.fin.min(hasta));
            let residentes = self.espacio.residentes(a, b - a).unwrap_or(0);
            let archivo = !z.privada() || z.fuente.is_some() && !z.propia;
            let mut p = a;
            while p < b {
                let esta = residentes >= b - a || residentes != 0 && self.espacio.residentes(p, PAGINA).unwrap_or(0) != 0;
                destino[((p - desde) / PAGINA) as usize] = u64::from(esta) << 63 | u64::from(archivo) << 61;
                p += PAGINA;
            }
        }
    }

    /// Bytes mapeados, residentes, de datos y de código (`/proc/<pid>/statm`).
    pub fn cuentas(&self) -> [u64; 4] {
        let zonas: Vec<Zona> = self.zonas.tomar().todas().cloned().collect();
        let mut c = [0u64; 4];
        // De una vez: quien vigila a otros programas pregunta por todos, muchas veces por
        // segundo, y cada uno tiene cientos de zonas.
        // Por tramos: en medio está la personalidad.
        for (piso, fin) in usuario::TRAMOS {
            let mut dentro = zonas.iter().filter(|z| z.inicio >= piso && z.fin <= fin);
            if let Some(a) = dentro.next() {
                let b = dentro.next_back().unwrap_or(a);
                c[1] += self.espacio.residentes(a.inicio, b.fin - a.inicio).unwrap_or(0);
            }
        }
        for z in &zonas {
            c[0] += z.largo();
            if z.privada() && z.permisos & prot::ESCRIBIR != 0 {
                c[2] += z.largo();
            }
            if z.permisos & prot::EJECUTAR != 0 && z.fuente.is_some() {
                c[3] += z.largo();
            }
        }
        c
    }
}

/// El archivo está en un montaje `noexec`.
fn sin_ejecutar(a: &Abierto) -> bool {
    a.montaje().is_some_and(|m| m.con_opcion("noexec"))
}

// ---------------------------------------------------------------------------
// brk, mprotect y mremap
// ---------------------------------------------------------------------------

/// `brk`: devuelve el fin que quedó; si no se pudo, el que había.
fn monticulo(h: &Hilo, m: &EspacioLinux, pedido: u64) -> u64 {
    let limites = h.proceso.limites.tomar().0;
    let mut zonas = m.zonas.tomar();
    let (inicio, actual) = (zonas.monticulo_inicio, zonas.monticulo_fin);
    if pedido < inicio || pedido - inicio > limites[limite::DATOS].0 || pedido > TOPE {
        return actual;
    }
    let (Some(viejo), Some(nuevo)) = (a_paginas(actual), a_paginas(pedido)) else {
        return actual;
    };
    if nuevo < viejo {
        if zonas.en(nuevo, viejo).any(|z| z.es(clase::SELLADA)) || m.vaciar_rango(&mut zonas, nuevo, viejo).is_err() {
            return actual;
        }
    } else if nuevo > viejo {
        let largo = nuevo - viejo;
        // Una página de guarda con lo que siga, como Linux.
        if !usuario::cabe(viejo, nuevo) || !zonas.libre(viejo, nuevo + PAGINA) || zonas.total.saturating_add(largo) > limites[limite::ESPACIO].0 {
            return actual;
        }
        let Ok((objeto, desplazamiento)) = m.objeto_anonimo(&zonas, viejo, nuevo) else {
            return actual;
        };
        let fijada = zonas.fijar_nuevas;
        let z = Zona {
            inicio: viejo,
            fin: nuevo,
            permisos: prot::LEER | prot::ESCRIBIR,
            maximos: prot::TODO,
            clase: if fijada { clase::FIJADA } else { 0 },
            objeto,
            desplazamiento,
            propia: true,
            fuente: None,
            nombre: Some(Arc::from("[heap]")),
            trozos: 1,
        };
        if m.mapear_nucleo(&z).is_err() {
            return actual;
        }
        m.agregar(&mut zonas, z);
        if fijada {
            drop(zonas);
            m.fijar_paginas(viejo, nuevo);
            zonas = m.zonas.tomar();
        }
    }
    zonas.monticulo_fin = pedido;
    pedido
}

fn proteger(h: &Hilo, m: &EspacioLinux, dir: u64, largo: u64, permisos: u32) -> Res {
    /// `PROT_SEM`, que no hace nada, y `PROT_GROWSDOWN`.
    const SEMAFORO: u32 = 8;
    const HACIA_ABAJO: u32 = 0x0100_0000;
    if permisos & !(prot::TODO | SEMAFORO | HACIA_ABAJO) != 0 {
        return Err(Errno::EINVAL);
    }
    let fin = rango(dir, largo, Errno::ENOMEM)?;
    if fin == dir {
        return Ok(0);
    }
    let mut p = permisos & prot::TODO;
    if h.proceso.personalidad.load(Ordering::Relaxed) & LEER_ES_EJECUTAR != 0 && p & prot::LEER != 0 {
        p |= prot::EJECUTAR;
    }
    let mut zonas = m.zonas.tomar();
    let mut desde = dir;
    if permisos & HACIA_ABAJO != 0 {
        desde = zonas.buscar(dir).filter(|z| z.es(clase::CRECE)).ok_or(Errno::EINVAL)?.inicio;
    }
    if zonas.en(desde, fin).any(|z| z.es(clase::SELLADA)) {
        return Err(Errno::EPERM);
    }
    // Lo que se puede, se cambia, aunque después haya un hueco.
    let mut hasta = desde;
    while hasta < fin {
        let z = zonas.buscar(hasta).cloned().ok_or(Errno::ENOMEM)?;
        let (a, b) = (hasta, z.fin.min(fin));
        hasta = b;
        if z.permisos == p {
            continue;
        }
        if p & !z.maximos != 0 || p & !z.permisos & prot::EJECUTAR != 0 && gana_prohibido(m) {
            return Err(Errno::EACCES);
        }
        zonas.partir(a);
        zonas.partir(b);
        let Some(mut z) = zonas.buscar(a).cloned() else {
            return Err(Errno::ENOMEM);
        };
        let antes = permisos_zona(&z);
        z.permisos = p;
        let copiar = p & prot::ESCRIBIR != 0 && z.privada() && !z.propia && m.con_objeto(&z) != 0;
        // Una zona que alternaba tiene páginas con cualquiera de los dos.
        if permisos_zona(&z) != antes || zonas.buscar(a).is_some_and(Zona::alterna) {
            m.proteger_nucleo(&z, a, b, permisos_zona(&z))?;
        }
        if copiar {
            // Sin juntarla todavía: la copia es solo de este tramo.
            zonas.cambiar(a, b, |v| v.permisos = p);
            let inicio = zonas.buscar(a).map_or(a, |z| z.inicio);
            m.hacer_propia(&mut zonas, inicio)?;
        } else {
            zonas.cambiar(a, b, |v| v.permisos = p);
        }
    }
    Ok(0)
}

/// `mremap(dir, largo, nuevo, banderas, destino)`.
fn remapear(h: &Hilo, m: &EspacioLinux, a: &Args) -> Res<u64> {
    const PUEDE_MOVER: u64 = 1;
    const FIJO: u64 = 2;
    const SIN_QUITAR: u64 = 4;
    let [dir, viejo, nuevo, banderas, destino, _] = *a;
    if banderas & !(PUEDE_MOVER | FIJO | SIN_QUITAR) != 0
        || banderas & (FIJO | SIN_QUITAR) != 0 && banderas & PUEDE_MOVER == 0
        || dir % PAGINA != 0
    {
        return Err(Errno::EINVAL);
    }
    let (viejo, nuevo) = (a_paginas(viejo).ok_or(Errno::EINVAL)?, a_paginas(nuevo).ok_or(Errno::EINVAL)?);
    if nuevo == 0 || nuevo > TOPE - MINIMA || banderas & SIN_QUITAR != 0 && viejo != nuevo {
        return Err(Errno::EINVAL);
    }
    let fin = dir.checked_add(viejo).filter(|f| *f <= TOPE).ok_or(Errno::EFAULT)?;
    let limites = h.proceso.limites.tomar().0;
    let mut zonas = m.zonas.tomar();
    let primera = zonas.buscar(dir).cloned().ok_or(Errno::EFAULT)?;
    if viejo == 0 {
        // Otra vista de lo mismo: solo tiene sentido compartida.
        if primera.privada() || banderas & PUEDE_MOVER == 0 {
            return Err(Errno::EINVAL);
        }
        let lugar = if banderas & FIJO != 0 { sitio_fijo(m, &mut zonas, destino, nuevo)? } else { zonas.hueco(nuevo, None)? };
        let mut z = primera;
        let salto = dir - z.inicio;
        z.desplazamiento += salto;
        if let Some(f) = &mut z.fuente {
            f.desplazamiento += salto;
        }
        (z.inicio, z.fin, z.trozos) = (lugar, lugar + nuevo, 1);
        m.mapear_nucleo(&z)?;
        zonas.agregar(z);
        return Ok(lugar);
    }
    if !zonas.cubierto(dir, fin) {
        return Err(Errno::EFAULT);
    }
    if zonas.en(dir, fin).any(|z| z.es(clase::SELLADA)) {
        return Err(Errno::EPERM);
    }
    if banderas & SIN_QUITAR != 0 && !zonas.en(dir, fin).all(Zona::anonima) {
        return Err(Errno::EINVAL);
    }
    if banderas & FIJO != 0 {
        let f = rango(destino, nuevo, Errno::EINVAL)?;
        if destino < MINIMA || destino < fin && dir < f {
            return Err(Errno::EINVAL);
        }
        if !usuario::cabe(destino, f) {
            return Err(Errno::ENOMEM);
        }
    } else if nuevo <= viejo && banderas & SIN_QUITAR == 0 {
        if nuevo < viejo {
            m.vaciar_rango(&mut zonas, dir + nuevo, fin)?;
        }
        return Ok(dir);
    }
    let crece = nuevo.saturating_sub(viejo);
    if zonas.total.saturating_add(crece) > limites[limite::ESPACIO].0 {
        return Err(Errno::ENOMEM);
    }
    if crece != 0 && zonas.buscar(fin - 1).is_some_and(|z| z.es(clase::FIJADA)) && !h.credenciales().puede(PUEDE_FIJAR)
        && zonas.fijados.saturating_add(crece) > limites[limite::FIJADA].0
    {
        return Err(Errno::EAGAIN);
    }
    // Donde está, si lo que sigue está libre.
    if banderas & (FIJO | SIN_QUITAR) == 0 && usuario::cabe(dir, dir + nuevo) && zonas.libre(fin, dir + nuevo) {
        alargar(m, &mut zonas, fin, dir + nuevo)?;
        return Ok(dir);
    }
    if banderas & PUEDE_MOVER == 0 {
        return Err(Errno::ENOMEM);
    }
    if nuevo < viejo {
        m.vaciar_rango(&mut zonas, dir + nuevo, fin)?;
    }
    let fin = dir + viejo.min(nuevo);
    let lugar = if banderas & FIJO != 0 { sitio_fijo(m, &mut zonas, destino, nuevo)? } else { zonas.hueco(nuevo, None)? };
    zonas.partir(dir);
    zonas.partir(fin);
    let partes: Vec<Zona> = zonas.en(dir, fin).cloned().collect();
    // Primero todo en el lugar nuevo; si algo falla, lo viejo sigue como estaba.
    let mut mudadas = Vec::with_capacity(partes.len());
    for z in &partes {
        let mut n = z.clone();
        n.inicio = lugar + (z.inicio - dir);
        n.fin = lugar + (z.fin - dir);
        n.trozos = 1;
        if let Err(e) = m.mapear_nucleo(&n) {
            m.quitar_nucleo(lugar, lugar + nuevo)?;
            return Err(e);
        }
        mudadas.push(n);
    }
    for z in &partes {
        z.objeto.mover();
    }
    let _ = zonas.sacar(dir, fin);
    m.quitar_nucleo(dir, fin)?;
    for n in mudadas {
        m.agregar(&mut zonas, n);
    }
    if banderas & SIN_QUITAR != 0 {
        // Lo viejo queda mapeado y vacío.
        for mut z in partes {
            (z.objeto, z.desplazamiento) = Objeto::para_anonima(z.inicio, z.largo())?;
            z.trozos = 1;
            z.clase &= !clase::FIJADA;
            m.mapear_nucleo(&z)?;
            zonas.agregar(z);
        }
    }
    if lugar + (fin - dir) < lugar + nuevo {
        alargar(m, &mut zonas, lugar + (fin - dir), lugar + nuevo)?;
    }
    Ok(lugar)
}

/// Deja libre el destino de un `mremap` con `MREMAP_FIXED`.
fn sitio_fijo(m: &EspacioLinux, zonas: &mut Zonas, destino: u64, largo: u64) -> Res<u64> {
    let fin = rango(destino, largo, Errno::EINVAL)?;
    if destino < MINIMA {
        return Err(Errno::EINVAL);
    }
    if !usuario::cabe(destino, fin) {
        return Err(Errno::ENOMEM);
    }
    if zonas.en(destino, fin).any(|z| z.es(clase::SELLADA)) {
        return Err(Errno::EPERM);
    }
    m.vaciar_rango(zonas, destino, fin)?;
    Ok(destino)
}

/// Alarga la zona que acaba en `fin` hasta `nuevo`; lo que sigue está libre.
fn alargar(m: &EspacioLinux, zonas: &mut Zonas, fin: u64, nuevo: u64) -> Res<()> {
    let z = zonas.anterior(fin).filter(|z| z.fin == fin).cloned().ok_or(Errno::EFAULT)?;
    let mut parte = z.clone();
    parte.inicio = fin;
    parte.fin = nuevo;
    parte.trozos = 1;
    let desde = z.desplazamiento + z.largo();
    if let Some(f) = &mut parte.fuente {
        f.desplazamiento += z.largo();
    }
    if z.anonima() {
        let cabe = desde.saturating_add(nuevo - fin) <= z.objeto.fin() && zonas.sin_usar(&z.objeto, desde, nuevo - fin, fin, fin);
        (parte.objeto, parte.desplazamiento) = if cabe { (z.objeto.clone(), desde) } else { Objeto::para_anonima(fin, nuevo - fin)? };
    } else if let Some(f) = parte.fuente.as_ref().filter(|_| z.propia) {
        // La copia acaba donde la zona: lo de más sale del archivo.
        (parte.objeto, parte.desplazamiento, parte.propia) = (f.objeto.clone(), f.desplazamiento, false);
    } else {
        parte.desplazamiento = desde;
    }
    m.mapear_nucleo(&parte)?;
    m.agregar(zonas, parte);
    Ok(())
}

/// `PR_SET_VMA_ANON_NAME`: el nombre con que sale en `maps`.
pub fn nombrar(m: &EspacioLinux, dir: u64, largo: u64, nombre: Option<&str>) -> Res<()> {
    let fin = rango(dir, largo, Errno::ENOMEM)?;
    if fin == dir {
        return Ok(());
    }
    let mut zonas = m.zonas.tomar();
    if zonas.en(dir, fin).any(|z| z.fuente.is_some()) {
        return Err(Errno::EBADF);
    }
    let nombre: Option<Arc<str>> = nombre.map(|n| Arc::from(alloc::format!("[anon:{n}]")));
    zonas.cambiar(dir, fin, |z| z.nombre = nombre.clone());
    if zonas.cubierto(dir, fin) { Ok(()) } else { Err(Errno::ENOMEM) }
}

/// `remap_file_pages`: la misma zona compartida con otra parte del archivo.
fn reordenar(m: &EspacioLinux, a: &Args) -> Res {
    let [dir, largo, permisos, pagina, ..] = *a;
    let dir = dir & !(PAGINA - 1);
    let fin = rango(dir, largo & !(PAGINA - 1), Errno::EINVAL)?;
    let desde = pagina.checked_mul(PAGINA).filter(|d| d.checked_add(largo).is_some()).ok_or(Errno::EINVAL)?;
    if permisos != 0 || fin == dir {
        return Err(Errno::EINVAL);
    }
    let mut zonas = m.zonas.tomar();
    let mut z = zonas.buscar(dir).filter(|z| !z.privada() && fin <= z.fin && z.fuente.is_some()).cloned().ok_or(Errno::EINVAL)?;
    if z.es(clase::SELLADA) {
        return Err(Errno::EPERM);
    }
    (z.inicio, z.fin, z.desplazamiento, z.trozos) = (dir, fin, desde, 1);
    if let Some(f) = &mut z.fuente {
        f.desplazamiento = desde;
    }
    m.vaciar_rango(&mut zonas, dir, fin)?;
    m.mapear_nucleo(&z)?;
    zonas.agregar(z);
    Ok(0)
}

// ---------------------------------------------------------------------------
// Consejos y consultas
// ---------------------------------------------------------------------------

fn aconsejar(h: &Hilo, m: &EspacioLinux, dir: u64, largo: u64, consejo: i32) -> Res {
    const YA: i32 = 3;
    const NO_HACE_FALTA: i32 = 4;
    const LIBERAR: i32 = 8;
    const QUITAR: i32 = 9;
    const SIN_HEREDAR: i32 = 10;
    const HEREDAR: i32 = 11;
    const SIN_VOLCAR: i32 = 16;
    const VOLCAR: i32 = 17;
    const VACIAR_AL_HEREDAR: i32 = 18;
    const GUARDAR_AL_HEREDAR: i32 = 19;
    const LLENAR_LEER: i32 = 22;
    const LLENAR_ESCRIBIR: i32 = 23;
    const NO_HACE_FALTA_FIJADA: i32 = 24;
    match consejo {
        // NORMAL, RANDOM, SEQUENTIAL, WILLNEED, páginas grandes, COLD, PAGEOUT.
        0..=YA | NO_HACE_FALTA | LIBERAR..=HEREDAR | 14..=GUARDAR_AL_HEREDAR | 20..=NO_HACE_FALTA_FIJADA => {}
        100 | 101 => return Err(Errno::EPERM),
        _ => return Err(Errno::EINVAL),
    }
    let fin = rango(dir, largo, Errno::EINVAL)?;
    if fin == dir {
        return Ok(0);
    }
    if matches!(consejo, LLENAR_LEER | LLENAR_ESCRIBIR) {
        {
            let zonas = m.zonas.tomar();
            if !zonas.cubierto(dir, fin) {
                return Err(Errno::ENOMEM);
            }
            let hace_falta = if consejo == LLENAR_LEER { prot::TODO } else { prot::ESCRIBIR };
            if !zonas.en(dir, fin).all(|z| z.permisos & hace_falta != 0) {
                return Err(Errno::EINVAL);
            }
        }
        m.llenar(dir, fin);
        return Ok(0);
    }
    let mut quitar_de: Vec<(Arc<Abierto>, u64, u64)> = Vec::new();
    let mut r = Ok(0);
    {
        let mut zonas = m.zonas.tomar();
        let vacia = matches!(consejo, NO_HACE_FALTA | NO_HACE_FALTA_FIJADA | LIBERAR);
        for z in zonas.en(dir, fin) {
            let fijada = z.es(clase::FIJADA) && consejo != NO_HACE_FALTA_FIJADA;
            // Vaciar algo sellado que no se puede escribir sería cambiarlo.
            if vacia && z.es(clase::SELLADA) && z.privada() && z.permisos & prot::ESCRIBIR == 0 {
                return Err(Errno::EPERM);
            }
            if vacia && fijada
                || matches!(consejo, LIBERAR | VACIAR_AL_HEREDAR) && !z.anonima()
                || consejo == QUITAR && (z.privada() || fijada)
            {
                return Err(Errno::EINVAL);
            }
            if consejo == QUITAR && z.maximos & prot::ESCRIBIR == 0 {
                return Err(Errno::EACCES);
            }
        }
        if !zonas.cubierto(dir, fin) {
            // Se hace en lo que hay, y se dice.
            r = Err(Errno::ENOMEM);
        }
        let (poner, sacar) = match consejo {
            SIN_HEREDAR => (clase::SIN_HEREDAR, 0),
            HEREDAR => (0, clase::SIN_HEREDAR),
            SIN_VOLCAR => (clase::SIN_VOLCAR, 0),
            VOLCAR => (0, clase::SIN_VOLCAR),
            VACIAR_AL_HEREDAR => (clase::VACIA_AL_HEREDAR, 0),
            GUARDAR_AL_HEREDAR => (0, clase::VACIA_AL_HEREDAR),
            _ => (0, 0),
        };
        if poner | sacar != 0 {
            zonas.cambiar(dir, fin, |z| z.clase = z.clase & !sacar | poner);
        } else if vacia {
            m.descartar(&mut zonas, dir, fin)?;
        } else if consejo == QUITAR {
            for z in zonas.en(dir, fin) {
                let (a, b) = (z.inicio.max(dir), z.fin.min(fin));
                match &z.fuente {
                    Some(f) => quitar_de.push((f.abierto.clone(), f.desplazamiento + (a - z.inicio), b - a)),
                    None => z.objeto.memoria.operar(OperacionMemoria::Descartar, z.en_objeto(a), b - a).map_err(error_de)?,
                }
            }
        } else if consejo == YA {
            for z in zonas.en(dir, fin) {
                let a = z.inicio.max(dir);
                let hay = z.objeto.fin().saturating_sub(z.en_objeto(a)).min(z.fin.min(fin) - a);
                // Traerlo antes es una sugerencia.
                let _ = z.objeto.memoria.operar(OperacionMemoria::Precargar, z.en_objeto(a), hay);
            }
        }
    }
    for (abierto, desde, cuanto) in quitar_de {
        /// `FALLOC_FL_KEEP_SIZE | FALLOC_FL_PUNCH_HOLE`.
        const HUECO: u32 = 3;
        abierto.archivo.reservar(h, HUECO, desde, cuanto)?;
    }
    r
}

impl EspacioLinux {
    /// Vacía de verdad lo privado de `[a, b)`: lo anónimo vuelve a cero y lo
    /// de un archivo, a lo que dice el archivo.
    fn descartar(&self, zonas: &mut Zonas, a: u64, b: u64) -> Res<()> {
        let mut de_archivo = Vec::new();
        for z in zonas.en(a, b).filter(|z| z.propia) {
            let (i, f) = (z.inicio.max(a), z.fin.min(b));
            if z.fuente.is_some() {
                de_archivo.push((i, f));
                continue;
            }
            if z.es(clase::FIJADA) {
                // Lo fijado no se descarta: se suelta, se vacía y se llena al tocarlo.
                let _ = z.objeto.memoria.operar(OperacionMemoria::Desbloquear, z.en_objeto(i), f - i);
            }
            z.objeto.memoria.operar(OperacionMemoria::Descartar, z.en_objeto(i), f - i).map_err(error_de)?;
        }
        let mut r = Ok(());
        for (i, f) in de_archivo {
            for vieja in zonas.sacar(i, f) {
                let mut z = vieja.clone();
                if let Some(fuente) = z.fuente.clone() {
                    (z.objeto, z.desplazamiento, z.propia, z.trozos) = (fuente.objeto, fuente.desplazamiento, false, 1);
                }
                match self.mapear_nucleo(&z) {
                    Ok(()) => {
                        zonas.agregar(z);
                        self.soltar(zonas, vieja);
                    }
                    Err(e) => {
                        zonas.agregar(vieja);
                        r = Err(e);
                    }
                }
            }
        }
        r
    }
}

fn sincronizar(h: &Hilo, m: &EspacioLinux, dir: u64, largo: u64, banderas: u32) -> Res {
    const SIN_ESPERAR: u32 = 1;
    const INVALIDAR: u32 = 2;
    const ESPERAR: u32 = 4;
    if banderas & !(SIN_ESPERAR | INVALIDAR | ESPERAR) != 0 || banderas & (SIN_ESPERAR | ESPERAR) == SIN_ESPERAR | ESPERAR {
        return Err(Errno::EINVAL);
    }
    let fin = rango(dir, largo, Errno::ENOMEM)?;
    if fin == dir {
        return Ok(0);
    }
    let mut archivos: Vec<Arc<Abierto>> = Vec::new();
    let cubierto = {
        let zonas = m.zonas.tomar();
        for z in zonas.en(dir, fin) {
            if banderas & INVALIDAR != 0 && z.es(clase::FIJADA) {
                return Err(Errno::EBUSY);
            }
            if let Some(f) = z.fuente.as_ref().filter(|_| !z.privada())
                && !archivos.iter().any(|a| Arc::ptr_eq(a, &f.abierto))
            {
                archivos.push(f.abierto.clone());
            }
        }
        zonas.cubierto(dir, fin)
    };
    if banderas & ESPERAR != 0 {
        for a in archivos {
            a.archivo.asegurar(h, true)?;
        }
    }
    if cubierto { Ok(0) } else { Err(Errno::ENOMEM) }
}

/// `mincore`. El núcleo dice cuántas páginas de una región están, no cuáles:
/// de una a medias se contesta que sí, que para quien lee por adelantado es lo
/// mismo que preguntar tarde.
fn presentes(m: &EspacioLinux, dir: u64, largo: u64, vector: u64) -> Res {
    let fin = rango(dir, largo, Errno::ENOMEM)?;
    if !m.zonas.tomar().cubierto(dir, fin) {
        return Err(Errno::ENOMEM);
    }
    let mut pagina = dir;
    let mut puestas = 0u64;
    while pagina < fin {
        let (hasta, esta) = match m.espacio.consultar(pagina) {
            Ok(r) if r.inicio + r.largo > pagina => ((r.inicio + r.largo).min(fin), r.residente != 0),
            _ => (pagina + PAGINA, false),
        };
        let mut faltan = (hasta - pagina) / PAGINA;
        let bloque = [esta as u8; 256];
        while faltan != 0 {
            let n = faltan.min(bloque.len() as u64);
            let donde = vector.checked_add(puestas).ok_or(Errno::EFAULT)?;
            usuario::escribir_bytes(donde, &bloque[..n as usize])?;
            puestas += n;
            faltan -= n;
        }
        pagina = hasta;
    }
    Ok(0)
}

fn fijar(h: &Hilo, m: &EspacioLinux, dir: u64, largo: u64, al_tocar: bool) -> Res {
    let desde = dir & !(PAGINA - 1);
    let fin = dir.checked_add(largo).and_then(a_paginas).filter(|f| *f <= FIN).ok_or(Errno::EINVAL)?;
    if fin == desde {
        return Ok(0);
    }
    let tope = h.proceso.limites.tomar().0[limite::FIJADA].0;
    {
        let mut zonas = m.zonas.tomar();
        let nuevos: u64 =
            zonas.en(desde, fin).filter(|z| !z.es(clase::FIJADA)).map(|z| z.fin.min(fin) - z.inicio.max(desde)).sum();
        if !h.credenciales().puede(PUEDE_FIJAR) && zonas.fijados.saturating_add(nuevos) > tope {
            return Err(if tope == 0 { Errno::EPERM } else { Errno::ENOMEM });
        }
        if !zonas.cubierto(desde, fin) {
            return Err(Errno::ENOMEM);
        }
        zonas.cambiar(desde, fin, |z| z.clase |= clase::FIJADA);
    }
    if !al_tocar {
        m.fijar_paginas(desde, fin);
    }
    Ok(0)
}

fn fijar_todo(h: &Hilo, m: &EspacioLinux, banderas: u32) -> Res {
    const AHORA: u32 = 1;
    const DESPUES: u32 = 2;
    const AL_TOCAR: u32 = 4;
    if banderas == 0 || banderas == AL_TOCAR || banderas & !(AHORA | DESPUES | AL_TOCAR) != 0 {
        return Err(Errno::EINVAL);
    }
    let tope = h.proceso.limites.tomar().0[limite::FIJADA].0;
    let sin_tope = h.credenciales().puede(PUEDE_FIJAR);
    if !sin_tope && tope == 0 {
        return Err(Errno::EPERM);
    }
    {
        let mut zonas = m.zonas.tomar();
        if banderas & AHORA != 0 {
            if !sin_tope && zonas.total > tope {
                return Err(Errno::ENOMEM);
            }
            zonas.cambiar(0, FIN, |z| z.clase |= clase::FIJADA);
        }
        zonas.fijar_nuevas = banderas & DESPUES != 0;
    }
    if banderas & AHORA != 0 && banderas & AL_TOCAR == 0 {
        m.fijar_paginas(0, FIN);
    }
    Ok(0)
}

fn soltar_fijadas(m: &EspacioLinux, dir: u64, largo: u64) -> Res {
    let desde = dir & !(PAGINA - 1);
    let fin = dir.checked_add(largo).and_then(a_paginas).filter(|f| *f <= FIN).ok_or(Errno::EINVAL)?;
    let mut zonas = m.zonas.tomar();
    for z in zonas.en(desde, fin).filter(|z| z.es(clase::FIJADA)) {
        let (i, f) = (z.inicio.max(desde), z.fin.min(fin));
        let hay = z.objeto.fin().saturating_sub(z.en_objeto(i)).min(f - i);
        // Lo que no se dejó fijar tampoco hay que soltarlo.
        let _ = z.objeto.memoria.operar(OperacionMemoria::Desbloquear, z.en_objeto(i), hay);
    }
    let todo = (dir, largo) == (0, FIN);
    if !todo && !zonas.cubierto(desde, fin) {
        return Err(Errno::ENOMEM);
    }
    zonas.cambiar(desde, fin, |z| z.clase &= !clase::FIJADA);
    Ok(0)
}

fn sellar(m: &EspacioLinux, dir: u64, largo: u64, banderas: u64) -> Res {
    let fin = rango(dir, largo, Errno::EINVAL)?;
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    let mut zonas = m.zonas.tomar();
    if !zonas.cubierto(dir, fin) {
        return Err(Errno::ENOMEM);
    }
    if fin > dir {
        zonas.cambiar(dir, fin, |z| z.clase |= clase::SELLADA);
    }
    Ok(0)
}

fn barreras(h: &Hilo, m: &EspacioLinux, orden: u32, banderas: u32) -> Res {
    const GLOBAL: u32 = 1;
    const GLOBAL_RAPIDA: u32 = 1 << 1;
    const PRIVADA: u32 = 1 << 3;
    const PRIVADA_CODIGO: u32 = 1 << 5;
    // Cada una y la que la registra, que es el bit siguiente.
    const TODAS: u32 = GLOBAL | GLOBAL_RAPIDA | GLOBAL_RAPIDA << 1 | PRIVADA | PRIVADA << 1 | PRIVADA_CODIGO | PRIVADA_CODIGO << 1;
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    match orden {
        0 => Ok(i64::from(TODAS)),
        GLOBAL | GLOBAL_RAPIDA => {
            // La barrera de un espacio la hace un hilo suyo: a los demás se
            // les pide salir, y al volver a entrar ya pasaron por una.
            m.barrera()?;
            for p in TABLA.todos().iter().filter(|p| p.pid != h.proceso.pid) {
                for otro in p.hilos() {
                    if let Some(n) = otro.nucleo.tomar().as_ref() {
                        // Si ya no corre el programa, no hay a quién sacar.
                        let _ = n.expulsar_huesped();
                    }
                }
            }
            Ok(0)
        }
        PRIVADA | PRIVADA_CODIGO => {
            if m.barreras.load(Ordering::Relaxed) & orden << 1 == 0 {
                return Err(Errno::EPERM);
            }
            m.barrera().map(|()| 0)
        }
        o if o & (GLOBAL_RAPIDA << 1 | PRIVADA << 1 | PRIVADA_CODIGO << 1) == o && o.is_power_of_two() => {
            m.barreras.fetch_or(o, Ordering::Relaxed);
            Ok(0)
        }
        _ => Err(Errno::EINVAL),
    }
}

// ---------------------------------------------------------------------------
// Memoria de otros procesos
// ---------------------------------------------------------------------------

/// `h` puede ver y tocar la memoria de `p`, como lo decide `ptrace`.
pub fn puede_ver(h: &Hilo, p: &Proceso) -> bool {
    const RASTREAR: u32 = 19;
    if p.pid == h.proceso.pid {
        return true;
    }
    let yo = h.credenciales();
    let principal = p.hilo_principal();
    if principal.as_ref().is_some_and(|o| !crate::procesos::landlock::alcanza(h, o)) {
        return false;
    }
    let Some(otro) = principal.map(|o| o.credenciales()) else {
        return yo.puede(RASTREAR);
    };
    if crate::procesos::espacios::puede_sobre(&yo, otro.espacio.as_ref(), RASTREAR) {
        return true;
    }
    let mismo = [otro.uid, otro.euid, otro.suid].iter().all(|u| *u == yo.uid) && [otro.gid, otro.egid, otro.sgid].iter().all(|g| *g == yo.gid);
    mismo && crate::procesos::espacios::alcanza(&yo, &otro) && p.volcable.load(Ordering::Relaxed) == 1
}

fn entre_procesos(h: &Hilo, a: &Args, escribir: bool) -> Res {
    let [pid, locales, cuantos, remotos, cuantos_remotos, banderas] = *a;
    if banderas != 0 {
        return Err(Errno::EINVAL);
    }
    let propios = usuario::leer_iovec(locales, cuantos as usize)?;
    if cuantos_remotos > 1024 {
        return Err(Errno::EINVAL);
    }
    let ajenos = usuario::leer_lista::<[u64; 2]>(remotos, cuantos_remotos as usize)?;
    let otro = TABLA.hilo(h.global(pid as i32)?).ok_or(Errno::ESRCH)?;
    if !puede_ver(h, &otro.proceso) || !crate::procesos::yama::deja(h, &otro) {
        return Err(Errno::EPERM);
    }
    let memoria = otro.memoria();
    let mut bufer = [0u8; 4096];
    let mut propios = propios.into_iter();
    let (mut aqui, mut queda) = (0u64, 0usize);
    let mut total = 0i64;
    for [mut dir, mut largo] in ajenos {
        while largo != 0 {
            if queda == 0 {
                match propios.next() {
                    Some((d, l)) => (aqui, queda) = (d, l),
                    None => return Ok(total),
                }
                continue;
            }
            let n = (largo.min(queda as u64) as usize).min(bufer.len());
            let permiso = if escribir { prot::ESCRIBIR } else { prot::TODO };
            let deja = memoria.zonas.tomar().buscar(dir).is_some_and(|z| z.permisos & permiso != 0);
            let hechos = if !deja {
                0
            } else if escribir {
                let leidos = usuario::leer_hasta(aqui, &mut bufer[..n]);
                memoria.escribir_ajena(dir, &bufer[..leidos], false)
            } else {
                let leidos = memoria.leer_ajena(dir, &mut bufer[..n]);
                usuario::escribir_hasta(aqui, &bufer[..leidos])
            };
            total += hechos as i64;
            if hechos < n {
                return if total == 0 { Err(Errno::EFAULT) } else { Ok(total) };
            }
            aqui += n as u64;
            queda -= n;
            dir = dir.wrapping_add(n as u64);
            largo -= n as u64;
        }
    }
    Ok(total)
}

fn proceso_de_fd(h: &Hilo, fd: i32) -> Res<Arc<Proceso>> {
    let abierto = h.descriptores().obtener(fd)?;
    crate::eventos::proceso_de(&*abierto.archivo).ok_or(Errno::EBADF)
}

/// `process_madvise(pidfd, iovec, cuantos, consejo, banderas)`.
fn aconsejar_a_otro(h: &Hilo, a: &Args) -> Res {
    if a[4] != 0 {
        return Err(Errno::EINVAL);
    }
    let tramos = usuario::leer_iovec(a[1], a[2] as usize)?;
    let p = proceso_de_fd(h, a[0] as i32)?;
    let otro = p.hilo_principal().ok_or(Errno::ESRCH)?;
    if !puede_ver(h, &p) {
        return Err(Errno::EPERM);
    }
    // Sobre otro solo valen los que no cambian lo que lee: COLD, PAGEOUT,
    // WILLNEED y COLLAPSE.
    let consejo = a[3] as i32;
    if p.pid != h.proceso.pid && !matches!(consejo, 3 | 20 | 21 | 25) {
        return Err(Errno::EINVAL);
    }
    let memoria = otro.memoria();
    let mut total = 0i64;
    for (dir, largo) in tramos {
        if let Err(e) = aconsejar(h, &memoria, dir, largo as u64, consejo) {
            return if total == 0 { Err(e) } else { Ok(total) };
        }
        total += largo as i64;
    }
    Ok(total)
}

/// `process_mrelease`: la memoria de quien ya va a morir se va con él; aquí
/// solo se comprueba que así sea.
fn recuperar_de(h: &Hilo, a: &Args) -> Res {
    if a[1] != 0 {
        return Err(Errno::EINVAL);
    }
    let p = proceso_de_fd(h, a[0] as i32)?;
    if p.hilo_principal().is_none() {
        return Err(Errno::ESRCH);
    }
    if p.saliendo.tomar().is_none() { Err(Errno::EINVAL) } else { Ok(0) }
}
