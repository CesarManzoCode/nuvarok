//! Los discos de la máquina, USB, internos y volúmenes armados con varios:
//! escribirlos o montarlos pide la protección `discos`, y tocar lo que arranca
//! una máquina pide además `arranque`.

mod raid;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::discos::{Bloques, Disco as Aparato, Discos as Aparatos, Origen};
use archivos::{Cliente as Archivos, OpcionesMontar};
use biblioteca::{Error, eprintln};
use comun::bloques::{AparatoBloques, ErrorBloques};
use disco::{InfoParticion, estado_gpt, gpt};
use entorno::ancla::{Disco, MAX_BYTES};
use entorno::llamar::{Fallo, R};
use usb::{EventoUsb, Suscripcion, mascara, tipo_evento};

use crate::llave::de_archivos;

const TIPO_EFI: &str = "C12A7328-F81F-11D2-BA4B-00A0C93EC93B";
/// Tramos pendientes de vaciar que se distinguen por conexión y disco.
const MAX_PENDIENTES: usize = 64;
/// `InfoGpt::mbr` de un disco con particiones MBR propias.
const MBR_PROPIO: u32 = 2;

/// `[inicio, fin)` en bloques del disco.
type Tramo = (u64, u64);

fn se_tocan(a: Tramo, b: Tramo) -> bool {
    a.0 < b.1 && b.0 < a.1
}

/// Lo que la tabla vigente de un disco dice que importa.
struct Mapa {
    /// Lo que no es tabla; `None` si el disco no tiene una GPT que se lea.
    usable: Option<Tramo>,
    /// Tiene otra tabla (MBR) o una GPT dañada: no se sabe dónde está lo que
    /// arranca.
    sin_entender: bool,
}

/// Un disco que está puesto. Al irse se olvida y su id no se vuelve a dar, así
/// que quien lo tenía no puede acabar escribiendo en el que ocupe su lugar.
struct Puesto {
    id: u32,
    aparato: Aparato,
    /// Es el disco desde el que arrancó Nuvarok.
    arranque: bool,
    mapa: Option<Mapa>,
    /// Todas las particiones EFI que se le han visto: reescribir la tabla no
    /// le quita la protección a la de antes.
    efi: Vec<Tramo>,
    /// Se escribió por el ancla y no se ha vaciado.
    sucio: bool,
}

struct Montado {
    id: u32,
    punto: String,
    disco: u32,
    tramo: Tramo,
    de_sistema: bool,
}

/// Una escritura ya comprobada contra el disco.
pub struct Escritura {
    id: u32,
    tramo: Tramo,
    pub toca_arranque: bool,
}

pub struct Discos {
    aparatos: Aparatos,
    /// Por dónde llega el disco de arranque, hasta que se le ve o se va.
    arranque: Option<Origen>,
    pub avisos: Option<Suscripcion>,
    puestos: Vec<Puesto>,
    siguiente: u32,
    montados: Vec<Montado>,
    /// Ya se anotó lo que estaba montado cuando el ancla empezó.
    montados_leidos: bool,
    /// Lo escrito y sin vaciar, por (conexión, disco).
    pendientes: BTreeMap<(u64, u32), Vec<Tramo>>,
    /// El servicio que arma volúmenes con varios discos.
    capas: Option<capas::Cliente>,
    /// Los discos internos que forman algún volumen y su nodo en `capas`: nadie
    /// más escribe en ellos.
    bases: BTreeMap<u32, u32>,
}

fn no_esta(id: u32) -> Fallo {
    Fallo::nuevo(Error::NoEncontrado, format!("no hay ningún disco {} (o ya se desconectó)", id))
}

fn de_bloques(b: &Bloques<'_>, e: ErrorBloques, que: &str) -> Fallo {
    match b.ultimo_error() {
        Some((error, texto)) => Fallo::nuevo(*error, format!("{} en el disco: {}", que, texto)),
        None => Fallo::nuevo(Error::Hardware, format!("{} en el disco: {:?}", que, e)),
    }
}

/// El tramo `[primero, primero + cantidad)` si cabe en el disco.
fn tramo(p: &Puesto, primero: u64, cantidad: u64) -> R<Tramo> {
    match primero.checked_add(cantidad) {
        Some(fin) if cantidad > 0 && fin <= p.aparato.bloques => Ok((primero, fin)),
        _ => Err(Fallo::nuevo(
            Error::FueraDeRango,
            format!("{} bloques desde el {} no caben en el disco {}, de {}", cantidad, primero, p.id, p.aparato.bloques),
        )),
    }
}

fn bloques_de_un_pedido(p: &Puesto, bytes: usize) -> R<u64> {
    let tamano = p.aparato.tamano_bloque as usize;
    if tamano == 0 || bytes == 0 || bytes > MAX_BYTES || bytes % tamano != 0 {
        return Err(Fallo::nuevo(
            Error::ArgumentoInvalido,
            format!("un pedido lleva bloques enteros de {} bytes, {} como mucho: llegaron {}", tamano, MAX_BYTES, bytes),
        ));
    }
    Ok((bytes / tamano) as u64)
}

/// La conexión por la que se usan los volúmenes armados como discos.
fn armados_de(capas: &capas::Cliente) -> Option<disco::Cliente> {
    capas.como_disco(false).inspect_err(|e| eprintln!("ancla: los volúmenes armados no se verán: {}", e)).ok()
}

impl Discos {
    pub fn nuevos(usb: Option<usb::Cliente>, internos: Option<disco::Cliente>, capas: Option<capas::Cliente>, arranque: Option<Origen>) -> Discos {
        let avisos = usb.as_ref().and_then(|u| match u.suscribir(mascara::CONEXION) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("ancla: usb no avisa de desconexiones: {} ({:?})", e.nombre(), e);
                None
            }
        });
        let armados = capas.as_ref().and_then(armados_de);
        let mut d = Discos {
            aparatos: Aparatos { usb, internos, armados },
            arranque,
            avisos,
            puestos: Vec::new(),
            siguiente: 1,
            montados: Vec::new(),
            montados_leidos: false,
            pendientes: BTreeMap::new(),
            capas,
            bases: BTreeMap::new(),
        };
        // Para reconocer el de arranque desde el principio.
        for t in d.repasar() {
            eprintln!("ancla: {}", t);
        }
        d
    }

    /// Lee los avisos de `usb`. `false` si el canal de avisos se cerró.
    pub fn atender_avisos(&mut self) -> bool {
        loop {
            let Some(s) = &self.avisos else { return false };
            match s.canal().leer() {
                Ok(m) => {
                    if let Ok(e) = usb::leer::<EventoUsb>(&m.datos)
                        && e.tipo == tipo_evento::DESCONEXION
                    {
                        self.quitar(|p| p.aparato.origen == Origen::Usb(e.dispositivo));
                        if self.arranque == Some(Origen::Usb(e.dispositivo)) {
                            self.arranque = None;
                        }
                    }
                }
                Err(Error::DebeEsperar) => return true,
                Err(_) => return false,
            }
        }
    }

    pub fn internos(&self) -> Option<&disco::Cliente> {
        self.aparatos.internos.as_ref()
    }

    /// `capas` terminó y la reemplaza `nueva`. Lo que tenía armado ya no existe, y
    /// sus números se van a repetir: se suelta todo. Devuelve lo que se perdió.
    pub fn cambiar_capas(&mut self, nueva: Option<capas::Cliente>, archivos: &Archivos) -> Vec<String> {
        let mut perdido = Vec::new();
        let mut montajes = archivos.montajes().unwrap_or_else(|e| {
            perdido.push(format!("no se pudo ver qué estaba montado de lo armado: {}", e));
            Vec::new()
        });
        montajes.retain(|m| m.disco.is_some_and(|d| matches!(d.origen, Origen::Armado(_))));
        // Lo último montado puede estar dentro de lo anterior.
        montajes.sort_by_key(|m| core::cmp::Reverse(m.id));
        for m in &montajes {
            perdido.push(match archivos.desmontar_perdido(m.id) {
                Ok(()) => format!("se desmontó «{}»; lo que no había llegado al disco se perdió", m.punto),
                Err(e) => format!("«{}» ya no sirve y no se pudo desmontar: {}", m.punto, e),
            });
        }
        self.montados.retain(|m| montajes.iter().all(|x| x.id != m.id));
        let armados = self.puestos.iter().filter(|p| matches!(p.aparato.origen, Origen::Armado(_)));
        perdido.extend(armados.map(|p| format!("el volumen «{}» ya no está armado: vuelva a armarlo", p.aparato.nombre)));
        self.quitar(|p| matches!(p.aparato.origen, Origen::Armado(_)));
        self.bases.clear();
        self.aparatos.armados = nueva.as_ref().and_then(armados_de);
        self.capas = nueva;
        perdido
    }

    fn quitar(&mut self, cual: impl Fn(&Puesto) -> bool) {
        let idos: Vec<u32> = self.puestos.iter().filter(|p| cual(p)).map(|p| p.id).collect();
        self.puestos.retain(|p| !idos.contains(&p.id));
        self.pendientes.retain(|k, _| !idos.contains(&k.1));
    }

    /// Pone al día los discos que hay. Devuelve lo que no se pudo saber.
    fn repasar(&mut self) -> Vec<String> {
        self.atender_avisos();
        let lista = self.aparatos.listar();
        // Si un servicio no contestó, de los suyos se conserva lo que se sabía.
        self.quitar(|p| {
            let contesto = match p.aparato.origen {
                Origen::Usb(_) => lista.usb,
                Origen::Interno(_) => lista.internos,
                Origen::Armado(_) => lista.armados,
            };
            contesto && !lista.discos.contains(&p.aparato)
        });
        for a in lista.discos {
            if self.puestos.iter().any(|p| p.aparato == a) {
                continue;
            }
            let arranque = self.arranque == Some(a.origen);
            if arranque {
                self.arranque = None;
            }
            self.puestos.push(Puesto { id: self.siguiente, aparato: a, arranque, mapa: None, efi: Vec::new(), sucio: false });
            self.siguiente += 1;
        }
        lista.fallos
    }

    fn indice(&mut self, id: u32) -> R<usize> {
        let fallos = self.repasar();
        self.puestos.iter().position(|p| p.id == id).ok_or_else(|| {
            let mut f = no_esta(id);
            for t in fallos {
                f.texto.push_str("; ");
                f.texto.push_str(&t);
            }
            f
        })
    }

    pub fn lista(&mut self) -> R<Vec<Disco>> {
        let fallos = self.repasar();
        if self.puestos.is_empty() && !fallos.is_empty() {
            return Err(Fallo::nuevo(Error::Hardware, fallos.join("; ")));
        }
        let ver = |p: &Puesto| Disco {
            id: p.id,
            tamano_bloque: p.aparato.tamano_bloque,
            bloques: p.aparato.bloques,
            nombre: p.aparato.nombre.clone(),
            arranque: p.arranque,
            interno: !matches!(p.aparato.origen, Origen::Usb(_)),
            armado: matches!(p.aparato.origen, Origen::Armado(_)),
        };
        Ok(self.puestos.iter().map(ver).collect())
    }

    pub fn leer(&mut self, id: u32, primero: u64, cantidad: u32) -> R<Vec<u8>> {
        let i = self.indice(id)?;
        let p = &self.puestos[i];
        let bytes = (cantidad as usize).saturating_mul(p.aparato.tamano_bloque as usize);
        bloques_de_un_pedido(p, bytes)?;
        tramo(p, primero, u64::from(cantidad))?;
        let mut v = vec![0; bytes];
        let mut b = self.aparatos.bloques(&p.aparato, 0, p.aparato.bloques, true);
        b.leer(primero, &mut v).map_err(|e| de_bloques(&b, e, "leer"))?;
        Ok(v)
    }

    fn mapa(&mut self, i: usize) -> R<&Mapa> {
        let p = &mut self.puestos[i];
        let mapa = match p.mapa.take() {
            Some(m) => m,
            None => {
                let (tamano, total) = (p.aparato.tamano_bloque, p.aparato.bloques);
                let mut b = self.aparatos.bloques(&p.aparato, 0, total, true);
                let tabla = gpt::leer_tabla(tamano, total, &mut |lba, n| {
                    let mut v = vec![0; n as usize * tamano as usize];
                    b.leer(lba, &mut v).map(|()| v)
                });
                let tabla = tabla.map_err(|e| de_bloques(&b, e, "leer la tabla de particiones"))?;
                let efi = tabla
                    .particiones
                    .iter()
                    .filter(|x: &&InfoParticion| gpt::guid_a_texto(&x.tipo).eq_ignore_ascii_case(TIPO_EFI))
                    .map(|x| (x.primer_lba, x.ultimo_lba.saturating_add(1)));
                for t in efi {
                    if !p.efi.contains(&t) {
                        p.efi.push(t);
                    }
                }
                let estado = tabla.info.estado;
                let valida = estado == estado_gpt::VALIDA || estado == estado_gpt::SOLO_RESPALDO;
                Mapa {
                    usable: valida.then(|| (tabla.info.primer_usable, tabla.info.ultimo_usable.saturating_add(1))),
                    sin_entender: !valida && (tabla.info.mbr == MBR_PROPIO || estado == estado_gpt::INVALIDA),
                }
            }
        };
        Ok(p.mapa.insert(mapa))
    }

    /// Si escribir ese tramo puede dejar una máquina sin arrancar: toca una
    /// partición EFI, o no se sabe dónde está lo que arranca y todo cuenta.
    fn arranque_en(&mut self, i: usize, t: Tramo) -> R<bool> {
        let m = self.mapa(i)?;
        let (sin_tabla, sin_entender) = (m.usable.is_none(), m.sin_entender);
        let p = &self.puestos[i];
        Ok(sin_entender || (p.arranque && sin_tabla) || p.efi.iter().any(|&e| se_tocan(e, t)))
    }

    pub fn toca_el_arranque(&mut self, id: u32, primero: u64, cantidad: u64) -> R<bool> {
        let i = self.indice(id)?;
        self.arranque_en(i, (primero, primero.saturating_add(cantidad)))
    }

    /// Comprueba que ese pedido de escritura se pueda hacer.
    pub fn preparar_escritura(&mut self, id: u32, primero: u64, bytes: usize) -> R<Escritura> {
        let i = self.indice(id)?;
        let n = bloques_de_un_pedido(&self.puestos[i], bytes)?;
        let tramo = tramo(&self.puestos[i], primero, n)?;
        let toca_arranque = self.arranque_en(i, tramo)?;
        Ok(Escritura { id, tramo, toca_arranque })
    }

    /// Niega lo que caiga sobre un tramo montado.
    fn libre_de_montajes(&mut self, id: u32, t: Tramo, archivos: &Archivos) -> R<()> {
        let origen = self.puestos.iter().find(|p| p.id == id).map(|p| p.aparato.origen);
        if matches!(origen, Some(Origen::Interno(i)) if self.bases.contains_key(&i)) {
            return Err(Fallo::nuevo(Error::Ocupado, format!("el disco {} es parte de un volumen armado: suéltelo antes (ver «raid»)", id)));
        }
        let encima = |m: &Montado| m.disco == id && se_tocan(m.tramo, t);
        if self.montados_leidos && !self.montados.iter().any(encima) {
            return Ok(());
        }
        let montajes = archivos.montajes().map_err(|e| de_archivos(e, "listar los montajes"))?;
        // Lo pudo desmontar otro.
        self.montados.retain(|m| montajes.iter().any(|x| x.id == m.id));
        if !self.montados_leidos {
            // `sistema` monta la instalación antes de que el ancla exista.
            for x in montajes {
                let Some(d) = x.disco else { continue };
                let Some(p) = self.puestos.iter().find(|p| p.aparato.origen == d.origen) else { continue };
                if self.montados.iter().all(|m| m.id != x.id) {
                    let tramo = (d.primero, d.primero.saturating_add(d.cantidad));
                    self.montados.push(Montado { id: x.id, punto: x.punto, disco: p.id, tramo, de_sistema: true });
                }
            }
            self.montados_leidos = true;
        }
        match self.montados.iter().find(|m| encima(m)) {
            Some(m) => Err(Fallo::nuevo(
                Error::Ocupado,
                format!("ese tramo del disco {} está montado en «{}»: desmóntelo antes", id, m.punto),
            )),
            None => Ok(()),
        }
    }

    pub fn escribir(&mut self, conexion: u64, e: &Escritura, datos: &[u8], archivos: &Archivos) -> R<()> {
        let (id, mut t) = (e.id, e.tramo);
        self.libre_de_montajes(id, t, archivos)?;
        let p = self.puestos.iter_mut().find(|p| p.id == id).ok_or_else(|| no_esta(id))?;
        let mut b = self.aparatos.bloques(&p.aparato, 0, p.aparato.bloques, false);
        let r = b.escribir(t.0, datos).map_err(|e| de_bloques(&b, e, "escribir"));
        // Aunque haya fallado, parte pudo llegar.
        p.sucio = true;
        if p.mapa.as_ref().and_then(|m| m.usable).is_none_or(|u| t.0 < u.0 || t.1 > u.1) {
            p.mapa = None;
        }
        let v = self.pendientes.entry((conexion, id)).or_default();
        v.retain(|&x| {
            let junto = x.0 <= t.1 && t.0 <= x.1;
            if junto {
                t = (t.0.min(x.0), t.1.max(x.1));
            }
            !junto
        });
        v.push(t);
        if v.len() > MAX_PENDIENTES {
            let todo = v.iter().fold(t, |m, x| (m.0.min(x.0), m.1.max(x.1)));
            *v = vec![todo];
        }
        r
    }

    /// A un disco en el que nadie escribió por aquí no se le manda nada.
    pub fn vaciar(&mut self, conexion: u64, id: u32) -> R<()> {
        let i = self.indice(id)?;
        let p = &mut self.puestos[i];
        if p.sucio {
            let mut b = self.aparatos.bloques(&p.aparato, 0, p.aparato.bloques, false);
            b.vaciar().map_err(|e| de_bloques(&b, e, "vaciar"))?;
            p.sucio = false;
        }
        self.pendientes.remove(&(conexion, id));
        Ok(())
    }

    /// La conexión se cerró: lo que escribió ya no está en curso.
    pub fn cerrada(&mut self, conexion: u64) {
        self.pendientes.retain(|k, _| k.0 != conexion);
    }

    /// Si `punto` está sobre, bajo o es un montaje que hizo el sistema.
    pub fn punto_del_sistema(&self, punto: &str) -> bool {
        let dentro = |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|r| r.starts_with('/'));
        self.montados.iter().any(|m| m.de_sistema && (dentro(punto, &m.punto) || dentro(&m.punto, punto)))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn montar(
        &mut self,
        archivos: &Archivos,
        id: u32,
        primero: u64,
        cantidad: u64,
        solo_lectura: bool,
        punto: &str,
        formato: &str,
        de_sistema: bool,
    ) -> R<String> {
        let i = self.indice(id)?;
        let t = tramo(&self.puestos[i], primero, cantidad)?;
        self.libre_de_montajes(id, t, archivos)?;
        if self.pendientes.iter().any(|(k, v)| k.1 == id && v.iter().any(|&x| se_tocan(x, t))) {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("en ese tramo del disco {} hay una escritura sin vaciar: vacíe el disco o cierre quien escribe", id),
            ));
        }
        let aparato = &self.puestos[i].aparato;
        let opciones = OpcionesMontar { solo_lectura, tamano_bloque: aparato.tamano_bloque, ..OpcionesMontar::default() };
        let (montaje, r) = self
            .aparatos
            .montar(archivos, punto, aparato, primero, cantidad, formato, &opciones)
            .map_err(|e| de_archivos(e, &format!("montar en «{}»", punto)))?;
        self.montados.push(Montado { id: montaje, punto: String::from(punto), disco: id, tramo: t, de_sistema });
        let mut texto = String::new();
        if r.solo_lectura && !r.motivo_solo_lectura.is_empty() {
            texto = format!("quedó de solo lectura: {}", r.motivo_solo_lectura);
        }
        for aviso in &r.avisos {
            if !texto.is_empty() {
                texto.push('\n');
            }
            texto.push_str(aviso);
        }
        Ok(texto)
    }

    pub fn desmontar(&mut self, archivos: &Archivos, punto: &str) -> R<()> {
        archivos.desmontar(punto, false).map_err(|e| de_archivos(e, &format!("desmontar «{}»", punto)))?;
        self.montados.retain(|m| m.punto != punto);
        Ok(())
    }
}
