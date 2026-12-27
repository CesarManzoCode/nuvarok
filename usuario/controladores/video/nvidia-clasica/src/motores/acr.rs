//! El arranque seguro: desde Maxwell 2 la gráfica solo deja correr en FECS,
//! GPCCS y SEC2 código firmado que pasó por el ACR. El ACR es un microcódigo
//! firmado que corre en el PMU (Maxwell 2 y GP100) o en SEC2 (los demás): lee
//! los otros de la VRAM, los comprueba y los deja en una zona que ya nadie más
//! puede escribir (WPR). Estructuras y secuencia: I-128.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Fallo, Firmware, espera};

use super::falcon::{self, Falcon};
use super::mmu::{self, Espacio, Permisos};
use super::nvfw::{Archivo, Atendido, Cargador, Firmado};
use crate::chip::{Chip, Familia};
use crate::mem::{self, Vram};

/// Los números con que el ACR conoce a cada falcon.
const PMU: u32 = 0;
pub const FECS: u32 = 2;
pub const GPCCS: u32 = 3;
const SEC2: u32 = 7;

/// `ctx_dma` de los cargadores: el espacio de microcódigos y el virtual.
const DMA_MICROCODIGO: u32 = 0;
const DMA_VIRTUAL: u32 = 1;
const DMA_MICROCODIGO_SEC2: u32 = 6;

const FORZAR_PRIVILEGIO: u32 = 8;
/// Fin de la lista de la WPR.
const NINGUNO: u32 = 0xffff_ffff;
/// Cuántos puede haber en la lista.
const LUGARES: u32 = 11;
/// Alineación de la WPR.
const ALINEAR: u64 = 0x4_0000;
/// Dónde ve cada microcódigo firmado su imagen.
const VIRTUAL_CARGAR: u64 = 0x10_0000;
const VIRTUAL_DESCARGAR: u64 = 0x20_0000;

/// Un microcódigo firmado listo para correr.
struct Listo {
    falcon: Falcon,
    cargador: Cargador,
    firmado: Firmado,
    memoria: (u64, u64),
    virtual_: u64,
    /// Lo que deja en el buzón si le fue bien, y el aviso que hay que limpiar.
    esperado: u32,
    aviso: u32,
}

pub struct Acr {
    familia: Familia,
    /// El BLD con argumentos (GP108 y GV100).
    bld2: bool,
    cargar: Listo,
    descargar: Listo,
    espacio: Espacio,
    instancia: u64,
    /// La WPR: dónde se reservó, cuánto, dónde empieza y dónde acaba.
    reserva: (u64, u64),
    wpr: (u64, u64),
    /// Con SEC2: la cola con su sistema.
    sec2: Option<Sec2>,
    puesto: bool,
}

fn preparar(
    vram: &mut Vram,
    regs: &Registros,
    espacio: &mut Espacio,
    falcon: Falcon,
    cargador: &Archivo,
    codigo: &Archivo,
    virtual_: u64,
    (esperado, aviso): (u32, u32),
) -> Result<Listo, Fallo> {
    let cargador = Cargador::de(cargador)?;
    let firmado = Firmado::de(codigo)?;
    let largo = firmado.imagen.len() as u64;
    let direccion = vram.reservar(largo, 0x1000)?;
    let r = espacio.mapear(regs, vram, virtual_, direccion, largo, Permisos::COMUN);
    if let Err(f) = r {
        vram.liberar(direccion, largo);
        return Err(f);
    }
    Ok(Listo { falcon, cargador, firmado, memoria: (direccion, largo), virtual_, esperado, aviso })
}

impl Acr {
    pub fn nuevo(regs: &Registros, chip: &Chip, vram: &mut Vram, fw: &Firmware, carpeta: &str) -> Result<Acr, Fallo> {
        let con_sec2 = chip.conjunto >= 0x132;
        let archivo = |n: &str| Archivo::leer(fw, format!("{carpeta}/{n}.bin"));
        let atendidos = {
            let mut v = Vec::new();
            v.push(Atendido::suelto(fw, carpeta, "fecs", FECS, 0)?);
            v.push(Atendido::suelto(fw, carpeta, "gpccs", GPCCS, FORZAR_PRIVILEGIO)?);
            v
        };
        let bld2 = chip.conjunto == 0x138 || chip.familia == Familia::Volta;
        let (mut atendidos, mut bld2_sec2) = (atendidos, bld2);
        if con_sec2 {
            // La segunda versión, si el chip la tiene, cambia de cargador.
            let (version, desc) = if bld2 {
                ("", archivo("sec2/desc")?)
            } else {
                match archivo("sec2/desc-1") {
                    Ok(d) => ("-1", d),
                    Err(_) => ("", archivo("sec2/desc")?),
                }
            };
            bld2_sec2 = bld2 || version == "-1";
            let (imagen, firma) = (archivo(&format!("sec2/image{version}"))?, archivo(&format!("sec2/sig{version}"))?);
            atendidos.insert(0, Atendido::descrito(&desc, imagen, firma, SEC2)?);
        }
        let bl = archivo("acr/bl")?;
        let bl_descarga = if con_sec2 { archivo("acr/unload_bl")? } else { archivo("acr/bl")? };
        let (cargar, descargar) = (archivo("acr/ucode_load")?, archivo("acr/ucode_unload")?);
        let pmu = Falcon::pmu(!con_sec2);
        let (en, sec2) = if con_sec2 {
            let a = falcon::aparatos(regs)
                .into_iter()
                .find(|a| a.tipo == falcon::TIPO_SEC2 && a.base != 0)
                .ok_or_else(|| Fallo::protocolo("la tabla del chip no tiene SEC2, que es quien arranca lo demás"))?;
            let f = Falcon::sec2(&a);
            (f, Some(Sec2::nuevo(f)))
        } else {
            (pmu, None)
        };
        let fin_descarga = match (chip.familia, con_sec2) {
            (Familia::Volta, _) => (0, 0),
            (_, true) => (0x1d, 0x10),
            _ => (0, 0x10),
        };
        // Desde aquí hay memoria reservada: si algo falla, se devuelve.
        let instancia = vram.reservar(0x1000, 0x1000)?;
        let mut espacio = match Espacio::nuevo(regs, chip, vram) {
            Ok(e) => e,
            Err(f) => {
                vram.liberar(instancia, 0x1000);
                return Err(f);
            }
        };
        let mut hechos: Vec<(u64, u64)> = alloc::vec![(instancia, 0x1000)];
        let r = (|| -> Result<(Listo, Listo, u64, u64, (u64, u64)), Fallo> {
            let c = preparar(vram, regs, &mut espacio, en, &bl, &cargar, VIRTUAL_CARGAR, (0, 0x10))?;
            hechos.push(c.memoria);
            let d = preparar(vram, regs, &mut espacio, pmu, &bl_descarga, &descargar, VIRTUAL_DESCARGAR, fin_descarga)?;
            hechos.push(d.memoria);
            mmu::limpiar(vram, instancia, 0x1000)?;
            espacio.unir(regs, instancia);
            espacio.invalidar(regs)?;
            let w = Wpr { con_sec2, bld2, bld2_sec2 };
            let largo = w.repartir(&atendidos)?.next_multiple_of(ALINEAR);
            // Con SEC2 hay dos copias: la primera es de donde el ACR lee.
            let total = if con_sec2 { largo * 2 } else { largo };
            let reserva = vram.reservar(total, ALINEAR)?;
            hechos.push((reserva, total));
            let inicio = if con_sec2 { reserva + largo } else { reserva };
            let imagen = w.armar(&atendidos, inicio, largo)?;
            mmu::limpiar(vram, reserva, total)?;
            mmu::volcar(vram, reserva, &imagen)?;
            Ok((c, d, reserva, total, (inicio, inicio + largo)))
        })();
        match r {
            Ok((cargar, descargar, reserva, total, wpr)) => Ok(Acr {
                familia: chip.familia,
                bld2,
                cargar,
                descargar,
                espacio,
                instancia,
                reserva: (reserva, total),
                wpr,
                sec2,
                puesto: false,
            }),
            Err(f) => {
                for (d, l) in hechos {
                    vram.liberar(d, l);
                }
                espacio.soltar(vram);
                Err(f)
            }
        }
    }

    /// Corre uno de los dos microcódigos firmados.
    fn correr(&mut self, regs: &Registros, vram: &Vram, cargar: bool) -> Result<(), Fallo> {
        let (wpr, reserva, con_sec2, bld2, inst) = (self.wpr, self.reserva.0, self.sec2.is_some(), self.bld2, self.instancia);
        let l = if cargar { &mut self.cargar } else { &mut self.descargar };
        l.falcon.reiniciar(regs)?;
        l.firmado.firmar(l.falcon.es_de_depuracion(regs))?;
        let datos = l.firmado.datos.0 as usize;
        if cargar {
            // Le dice qué zona proteger, dentro de sus propios datos.
            let mut poner = |d: usize, v: u32| -> Result<(), Fallo> {
                let sitio = l.firmado.imagen.get_mut(datos + d..datos + d + 4);
                sitio.ok_or_else(|| Fallo::protocolo("el ACR no trae sitio para su descriptor"))?.copy_from_slice(&v.to_le_bytes());
                Ok(())
            };
            let zona = [(wpr.0 >> 8) as u32, (wpr.1 >> 8) as u32, 1, 0xf, 0xc, 2];
            // La versión de SEC2 lleva cuatro firmas antes de lo mismo.
            let base = if con_sec2 { 0x210 } else { 0x200 };
            poner(base, 1)?;
            poner(base + 0x0c, 2)?;
            for (i, v) in zona.into_iter().enumerate() {
                poner(base + 0x10 + i * 4, v)?;
            }
            if con_sec2 {
                poner(base + 0x28, (reserva >> 8) as u32)?;
            }
        }
        mmu::volcar(vram, l.memoria.0, &l.firmado.imagen)?;
        mem::asentar(regs)?;
        l.falcon.unir(regs, inst)?;
        // El cargador va al final de la IMEM y su descriptor al principio de la DMEM.
        let codigo = &l.cargador.codigo;
        let tope = l.falcon.codigo(regs);
        let donde = tope.checked_sub(codigo.len() as u32).ok_or_else(|| {
            Fallo::protocolo(format!("el cargador del ACR ({:#x} bytes) no cabe en {} ({tope:#x})", codigo.len(), l.falcon.nombre))
        })?;
        l.falcon.poner_codigo_con_etiqueta(regs, donde, l.cargador.entrada >> 8, codigo, false);
        let f = &l.firmado;
        let bld = bld_seguro(DMA_VIRTUAL, l.virtual_, f.abierto, (f.seguro.1, f.seguro.2), 0, l.virtual_ + u64::from(f.datos.0), f.datos.1, bld2.then_some((0, 0)));
        l.falcon.poner_datos(regs, 0, &bld);
        let que = if cargar { "cargar" } else { "descargar" };
        let buzon = l.falcon.correr(regs, l.cargador.entrada).map_err(|f| f.en(que))?;
        if l.aviso != 0 {
            l.falcon.escribir(regs, 0x004, l.aviso);
        }
        if buzon != l.esperado {
            return Err(Fallo::protocolo(format!(
                "el arranque seguro contestó {buzon:#x} al {que} (se esperaba {:#x}); {}; WPR {:#x}–{:#x}",
                l.esperado,
                l.falcon.estado(regs),
                self.wpr.0,
                self.wpr.1
            )));
        }
        Ok(())
    }

    /// Lo que la gráfica dice que tiene protegido.
    pub fn protegido(regs: &Registros) -> (u64, u64) {
        let leer = |i: u32| {
            regs.escribir32(0x10_0cd4, i);
            u64::from(regs.leer32(0x10_0cd4) & 0xffff_ff00) << 8
        };
        (leer(2), leer(3) + 0x2_0000)
    }

    /// Deja los microcódigos comprobados y a SEC2 corriendo.
    pub fn poner(&mut self, regs: &Registros, vram: &Vram) -> Result<(), Fallo> {
        if self.puesto {
            return Ok(());
        }
        self.correr(regs, vram, true)?;
        let (desde, hasta) = Acr::protegido(regs);
        if desde != self.wpr.0 || hasta < self.wpr.1 {
            return Err(Fallo::protocolo(format!(
                "el ACR dijo que sí, pero la zona protegida es {desde:#x}–{hasta:#x} y tenía que ser {:#x}–{:#x}",
                self.wpr.0, self.wpr.1
            )));
        }
        self.puesto = true;
        if let Some(s) = self.sec2.as_mut() {
            s.arrancar(regs)?;
        }
        Ok(())
    }

    /// Deja FECS y GPCCS cargados y parados, listos para que se arranquen.
    pub fn arrancar_graficos(&mut self, regs: &Registros, vram: &Vram) -> Result<(), Fallo> {
        if self.sec2.is_none() {
            // Aquí los carga el propio ACR: para volver a hacerlo hay que
            // quitarlo y ponerlo.
            if self.puesto {
                self.quitar(regs, vram)?;
            }
            return self.poner(regs, vram);
        }
        self.poner(regs, vram)?;
        if let Some(s) = self.sec2.as_mut() {
            s.cargar_falcon(regs, FECS, "FECS")?;
            s.cargar_falcon(regs, GPCCS, "GPCCS")?;
        }
        Ok(())
    }

    /// Devuelve la zona protegida: antes de dormir, de soltar su memoria o de
    /// volver a empezar.
    pub fn quitar(&mut self, regs: &Registros, vram: &Vram) -> Result<(), Fallo> {
        if !self.puesto {
            return Ok(());
        }
        if let Some(s) = self.sec2.as_mut() {
            s.apagar(regs);
        }
        self.puesto = false;
        self.correr(regs, vram, false)
    }

    /// La energía se fue: ya no hay nada protegido ni corriendo.
    pub fn olvidar(&mut self) {
        self.puesto = false;
        if let Some(s) = self.sec2.as_mut() {
            s.lista = None;
        }
    }

    pub fn describir(&self, regs: &Registros) -> String {
        let quien = if self.sec2.is_some() { "SEC2" } else { "el PMU" };
        format!(
            "arranque seguro por {quien} ({}): {}, zona protegida {:#x}–{:#x}",
            self.familia.nombre(),
            if self.puesto { "puesto" } else { "sin poner" },
            Acr::protegido(regs).0,
            Acr::protegido(regs).1
        )
    }

    pub fn soltar(self, vram: &mut Vram) {
        for (d, l) in [self.reserva, self.cargar.memoria, self.descargar.memoria, (self.instancia, 0x1000)] {
            vram.liberar(d, l);
        }
        self.espacio.soltar(vram);
    }
}

/// El descriptor que lee el cargador de los firmados y de FECS y GPCCS
/// (`flcn_bl_dmem_desc` v1, y v2 con argumentos).
#[allow(clippy::too_many_arguments)]
fn bld_seguro(
    dma: u32,
    codigo: u64,
    abierto: (u32, u32),
    seguro: (u32, u32),
    entrada: u32,
    datos: u64,
    largo_datos: u32,
    argumentos: Option<(u32, u32)>,
) -> Vec<u8> {
    let mut b = alloc::vec![0u8; 32];
    let mut p = |v: u32| b.extend_from_slice(&v.to_le_bytes());
    p(dma);
    p(codigo as u32);
    p((codigo >> 32) as u32);
    for v in [abierto.0, abierto.1, seguro.0, seguro.1, entrada] {
        p(v);
    }
    p(datos as u32);
    p((datos >> 32) as u32);
    p(largo_datos);
    if let Some((cuantos, donde)) = argumentos {
        p(cuantos);
        p(donde);
    }
    b
}

/// El descriptor de la primera versión de SEC2 (`loader_config_v1`).
fn bld_sec2(a: &Atendido, base: u64) -> Vec<u8> {
    let mut b = Vec::new();
    let mut p = |v: u32| b.extend_from_slice(&v.to_le_bytes());
    let datos = base + u64::from(a.datos.0);
    p(0);
    p(DMA_MICROCODIGO_SEC2);
    p(base as u32);
    p((base >> 32) as u32);
    for v in [a.programa_largo, a.codigo.1, a.entrada] {
        p(v);
    }
    p(datos as u32);
    p((datos >> 32) as u32);
    p(a.datos.1);
    p(base as u32);
    p((base >> 32) as u32);
    p(1);
    p(falcon::EMEM);
    b
}

/// Dónde queda cada atendido en la WPR.
#[derive(Clone, Copy)]
struct Sitio {
    cabecera: u32,
    imagen: u32,
    bld: u32,
}

/// Lo que cambia de forma en la imagen de la WPR.
struct Wpr {
    con_sec2: bool,
    bld2: bool,
    bld2_sec2: bool,
}

impl Wpr {
    fn largo_bld(&self, a: &Atendido) -> u32 {
        match (a.numero == SEC2, self.bld2, self.bld2_sec2) {
            (true, _, false) => 56,
            (true, _, true) | (false, true, _) => 0x54,
            (false, false, _) => 0x4c,
        }
    }

    fn sitios(&self, atendidos: &[Atendido]) -> Option<(Vec<Sitio>, u32)> {
        // La segunda forma lleva un campo más y sitio para las sub-WPR.
        let (entrada, extra, firma) = if self.con_sec2 { (24, 0x100, 192) } else { (20, 0, 76) };
        let mut d = LUGARES * entrada;
        if extra != 0 {
            d = d.next_multiple_of(256) + extra;
        }
        let mut lista = Vec::new();
        for a in atendidos {
            let cabecera = d.checked_next_multiple_of(256)?;
            let imagen = cabecera.checked_add(firma + 48)?.checked_next_multiple_of(0x1000)?;
            let bld = imagen.checked_add(a.imagen.len() as u32)?.checked_next_multiple_of(256)?;
            d = bld.checked_add(self.largo_bld(a).next_multiple_of(256))?;
            lista.push(Sitio { cabecera, imagen, bld });
        }
        Some((lista, d))
    }

    fn repartir(&self, atendidos: &[Atendido]) -> Result<u64, Fallo> {
        let (_, largo) = self.sitios(atendidos).ok_or_else(|| Fallo::protocolo("los microcódigos no caben en la zona protegida"))?;
        Ok(u64::from(largo))
    }

    /// La imagen entera, para quien la vea desde `inicio`.
    fn armar(&self, atendidos: &[Atendido], inicio: u64, largo: u64) -> Result<Vec<u8>, Fallo> {
        let (sitios, _) = self.sitios(atendidos).ok_or_else(|| Fallo::protocolo("los microcódigos no caben en la zona protegida"))?;
        let mut w = alloc::vec![0u8; largo as usize];
        let mut poner = |d: u32, datos: &[u8]| -> Result<(), Fallo> {
            let d = d as usize;
            w.get_mut(d..d + datos.len()).ok_or_else(|| Fallo::protocolo("algo no cabe en la zona protegida"))?.copy_from_slice(datos);
            Ok(())
        };
        let mut lista: Vec<u8> = Vec::new();
        for (a, s) in atendidos.iter().zip(&sitios) {
            let firma = if self.con_sec2 { 192 } else { 76 };
            if a.firma.len() != firma {
                return Err(Fallo::protocolo(format!("la firma del falcon {} mide {} bytes y tenía que medir {firma}", a.numero, a.firma.len())));
            }
            let mut p = |v: u32| lista.extend_from_slice(&v.to_le_bytes());
            p(a.numero);
            p(s.cabecera);
            p(if self.con_sec2 { SEC2 } else { PMU });
            // Con SEC2, los demás se cargan cuando se le piden.
            p(u32::from(self.con_sec2 && a.numero != SEC2));
            if self.con_sec2 {
                // La versión que dice la firma.
                p(u32::from_le_bytes([a.firma[80], a.firma[81], a.firma[82], a.firma[83]]));
            }
            // Estado: copiar.
            p(1);
            let (ucodigo, ldatos) = a.ucodigo().ok_or_else(|| Fallo::protocolo("un microcódigo con largos imposibles"))?;
            let programa = u64::from(s.imagen) + u64::from(a.programa);
            let largo_bld = self.largo_bld(a);
            let mut cabecera = a.firma.clone();
            for v in [
                s.imagen,
                ucodigo,
                ldatos,
                a.cargador,
                a.cargador_en,
                s.bld,
                largo_bld.next_multiple_of(256),
                a.programa.wrapping_add(a.codigo.0),
                a.codigo.1,
                a.programa.wrapping_add(a.datos.0),
                a.datos.1,
                a.banderas,
            ] {
                cabecera.extend_from_slice(&v.to_le_bytes());
            }
            poner(s.cabecera, &cabecera)?;
            poner(s.imagen, &a.imagen)?;
            let base = inicio + programa;
            let bld = if a.numero == SEC2 {
                if self.bld2_sec2 {
                    bld_seguro(DMA_MICROCODIGO_SEC2, base, a.codigo, (0, 0), a.entrada, base + u64::from(a.datos.0), a.datos.1, Some((1, falcon::EMEM)))
                } else {
                    bld_sec2(a, base)
                }
            } else {
                let codigo = base + u64::from(a.codigo.0);
                let datos = base + u64::from(a.datos.0);
                bld_seguro(DMA_MICROCODIGO, codigo, a.codigo, (0, 0), a.entrada, datos, a.datos.1, self.bld2.then_some((0, 0)))
            };
            poner(s.bld, &bld)?;
        }
        lista.extend_from_slice(&NINGUNO.to_le_bytes());
        poner(0, &lista)?;
        Ok(w)
    }
}

// --- El sistema de SEC2 -----------------------------------------------------------------

/// Una cola de SEC2 en su memoria: registros de cabeza y cola, y dónde está.
#[derive(Clone, Copy, Debug)]
struct Cola {
    cabeza: usize,
    fin: usize,
    desde: u32,
    largo: u32,
}

struct Sec2 {
    falcon: Falcon,
    /// Las colas de órdenes y de mensajes, cuando ya dijo dónde están.
    lista: Option<(Cola, Cola)>,
    secuencia: u8,
}

const UNIDAD_INICIO: u8 = 1;
const UNIDAD_APAGAR: u8 = 6;
const UNIDAD_ACR: u8 = 8;

impl Sec2 {
    fn nuevo(falcon: Falcon) -> Sec2 {
        Sec2 { falcon, lista: None, secuencia: 0 }
    }

    /// Lo pone a correr y espera a que diga dónde están sus colas.
    fn arrancar(&mut self, regs: &Registros) -> Result<(), Fallo> {
        let f = self.falcon;
        self.lista = None;
        f.arrancar(regs);
        let (cabeza, fin) = (0xa30, 0xa34);
        let llego = espera::hasta(1_000_000, || {
            let c = f.leer(regs, cabeza);
            c != 0 && c != f.leer(regs, fin)
        });
        if !llego {
            return Err(Fallo::plazo(&format!("el sistema de SEC2 no saluda ({})", f.estado(regs))));
        }
        let desde = f.leer(regs, fin);
        // El saludo: cabecera, tipo, cuántas colas, y las dos colas.
        let mut m = [0u8; 32];
        f.sacar_datos(regs, desde, &mut m);
        let (unidad, largo, tipo) = (m[0], m[1], m[4]);
        if unidad != UNIDAD_INICIO || tipo != 0 || usize::from(largo) < 24 {
            return Err(Fallo::protocolo(format!("el sistema de SEC2 saludó con {m:02x?}")));
        }
        let cola = |i: usize| {
            let b = &m[8 + i * 8..16 + i * 8];
            let (donde, mide) = (u32::from_le_bytes([b[0], b[1], b[2], b[3]]), u32::from(u16::from_le_bytes([b[4], b[5]])));
            (donde, mide, usize::from(b[6]), b[7])
        };
        let (mut ordenes, mut mensajes) = (None, None);
        for i in 0..2 {
            let (desde, largo, indice, cual) = cola(i);
            if indice > 7 || largo < 64 {
                return Err(Fallo::protocolo(format!("el sistema de SEC2 describe una cola imposible: {m:02x?}")));
            }
            let base = if cual == 1 { 0xa30 } else { 0xa00 };
            let c = Cola { cabeza: base + indice * 8, fin: base + 4 + indice * 8, desde, largo };
            *(if cual == 1 { &mut mensajes } else { &mut ordenes }) = Some(c);
        }
        f.escribir(regs, fin, desde.wrapping_add(u32::from(largo).next_multiple_of(4)));
        self.lista = ordenes.zip(mensajes);
        if self.lista.is_none() {
            return Err(Fallo::protocolo("el sistema de SEC2 no dijo dónde están sus dos colas"));
        }
        Ok(())
    }

    fn colas(&self) -> Result<(Cola, Cola), Fallo> {
        self.lista.ok_or_else(|| Fallo::protocolo("el sistema de SEC2 no está corriendo"))
    }

    /// Manda una orden: cabecera de cuatro bytes y su cuerpo.
    fn mandar(&mut self, regs: &Registros, unidad: u8, cuerpo: &[u8]) -> Result<u8, Fallo> {
        let (o, _) = self.colas()?;
        let f = self.falcon;
        self.secuencia = self.secuencia.wrapping_add(1);
        let numero = self.secuencia;
        let largo = 4 + cuerpo.len();
        let mut orden = alloc::vec![unidad, largo as u8, 3, numero];
        orden.extend_from_slice(cuerpo);
        orden.resize(largo.next_multiple_of(4), 0);
        let mide = orden.len() as u32;
        let hay_sitio = |cabeza: u32| -> Option<bool> {
            let fin = f.leer(regs, o.fin);
            if cabeza >= fin {
                // Hasta el final, dejando sitio para la vuelta.
                let libre = (o.desde + o.largo).saturating_sub(cabeza).saturating_sub(4);
                if mide <= libre {
                    return Some(false);
                }
                return (mide < fin.saturating_sub(o.desde)).then_some(true);
            }
            (mide < fin - cabeza).then_some(false)
        };
        let mut sitio = None;
        espera::hasta(2_000_000, || {
            sitio = hay_sitio(f.leer(regs, o.cabeza));
            sitio.is_some()
        });
        let vuelta = sitio.ok_or_else(|| Fallo::plazo("la cola de órdenes de SEC2 no se vacía"))?;
        let mut cabeza = f.leer(regs, o.cabeza);
        if vuelta {
            f.poner_datos(regs, cabeza, &[0, 4, 0, 0]);
            cabeza = o.desde;
        }
        f.poner_datos(regs, cabeza, &orden);
        f.escribir(regs, o.cabeza, cabeza + mide);
        Ok(numero)
    }

    /// Espera la respuesta a la orden `numero` y da su cuerpo.
    fn respuesta(&mut self, regs: &Registros, numero: u8) -> Result<Vec<u8>, Fallo> {
        let (_, q) = self.colas()?;
        let f = self.falcon;
        // Puede haber otros mensajes antes; no más de los que caben en la cola.
        for _ in 0..64 {
            if !espera::hasta(1_000_000, || f.leer(regs, q.cabeza) != f.leer(regs, q.fin)) {
                break;
            }
            let mut desde = f.leer(regs, q.fin);
            if f.leer(regs, q.cabeza) < desde {
                desde = q.desde;
            }
            let mut cab = [0u8; 4];
            f.sacar_datos(regs, desde, &mut cab);
            let largo = usize::from(cab[1]);
            if !(4..=128).contains(&largo) {
                return Err(Fallo::protocolo(format!("SEC2 mandó un mensaje de {largo} bytes")));
            }
            let mut cuerpo = alloc::vec![0u8; largo - 4];
            if !cuerpo.is_empty() {
                f.sacar_datos(regs, desde + 4, &mut cuerpo);
            }
            f.escribir(regs, q.fin, desde + largo.next_multiple_of(4) as u32);
            f.escribir(regs, 0x004, 0x40);
            if cab[3] == numero && cab[0] != 0 {
                return Ok(cuerpo);
            }
        }
        Err(Fallo::plazo(&format!("SEC2 no contesta ({})", f.estado(regs))))
    }

    /// Le pide que reinicie un falcon y le cargue su microcódigo comprobado.
    fn cargar_falcon(&mut self, regs: &Registros, cual: u32, nombre: &str) -> Result<(), Fallo> {
        let mut cuerpo = alloc::vec![0u8; 8];
        cuerpo.extend_from_slice(&cual.to_le_bytes());
        let n = self.mandar(regs, UNIDAD_ACR, &cuerpo)?;
        let r = self.respuesta(regs, n)?;
        let dato = |d: usize| r.get(d..d + 4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
        match (dato(4), dato(8)) {
            (Some(0), Some(c)) if c == cual => Ok(()),
            (Some(e), _) => Err(Fallo::protocolo(format!("SEC2 no pudo cargar {nombre}: error {e:#x}"))),
            _ => Err(Fallo::protocolo(format!("SEC2 contestó corto al cargar {nombre}: {r:02x?}"))),
        }
    }

    /// Le pide que se despida, para que suelte lo protegido.
    fn apagar(&mut self, regs: &Registros) {
        if self.lista.is_some()
            && let Ok(n) = self.mandar(regs, UNIDAD_APAGAR, &[])
        {
            // Si no contesta o no se detiene, el reinicio que viene lo para igual.
            let _ = self.respuesta(regs, n);
            espera::hasta(2_000_000, || self.falcon.leer(regs, 0x100) & 0x10 != 0);
        }
        self.lista = None;
    }
}

// --- La zona de video protegido ---------------------------------------------------------

/// GP102 y siguientes arrancan con parte de la VRAM cerrada (VPR) hasta que un
/// microcódigo firmado, que corre en NVDEC, la limpia y la abre.
pub fn abrir_vpr(regs: &Registros, fw: &Firmware, carpeta: &str) -> Result<bool, Fallo> {
    let cerrada = || {
        regs.escribir32(0x10_0cd0, 2);
        regs.leer32(0x10_0cd0) & 0x10 != 0
    };
    if !cerrada() {
        return Ok(false);
    }
    let a = Archivo::leer(fw, format!("{carpeta}/nvdec/scrubber.bin"))?;
    let mut f = Firmado::de(&a)?;
    let nvdec = falcon::aparatos(regs)
        .into_iter()
        .find(|a| a.tipo == falcon::TIPO_NVDEC && a.base != 0)
        .map(|a| Falcon::nvdec(&a))
        .ok_or_else(|| Fallo::protocolo("la tabla del chip no tiene NVDEC, que es quien abre la memoria protegida"))?;
    nvdec.reiniciar(regs)?;
    f.firmar(nvdec.es_de_depuracion(regs))?;
    nvdec.sin_espacio(regs);
    let parte = |d: u32, l: u32| f.imagen.get(d as usize..(d + l) as usize).unwrap_or(&[]);
    // El código abierto empieza donde dice su cabecera; en la imagen, al principio.
    nvdec.poner_codigo(regs, f.abierto.0, parte(0, f.abierto.1), false);
    nvdec.poner_codigo(regs, f.seguro.1, parte(f.seguro.0, f.seguro.2), true);
    nvdec.poner_datos(regs, 0, parte(f.datos.0, f.datos.1));
    let buzon = nvdec.correr(regs, f.abierto.0)?;
    if buzon != 0 || cerrada() {
        return Err(Fallo::protocolo(format!("la memoria protegida no se abrió: {}", nvdec.estado(regs))));
    }
    Ok(true)
}
