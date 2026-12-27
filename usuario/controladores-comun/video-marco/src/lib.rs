//! Lo que comparten las gráficas sin aceleración propia (las de máquinas
//! virtuales, las de servidores y los adaptadores USB): los búferes, los modos
//! de una pantalla virtual, el cambio entero o nada, el puntero y el repaso
//! periódico de lo que hay que mandar al aparato. Declaración:
//! `docs/declaraciones/video-marco.md`.
//!
//! El módulo pone un `Chip` (lo que toca sus registros) y `Marco` hace de él un
//! `ControladorVideo`.

#![no_std]

extern crate alloc;

pub mod dispi;
pub mod i2c;
pub mod memoria;
pub mod puertos;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::Comun;
use controlador::familias::video::{
    BuferCreado, CambioPantalla, Capacidades, ClasePlano, ControladorVideo, Cuando, Donde, Encendida, EstadoConector, EstadoMemoria,
    EstadoPlano, Forma, FormaCursor, Formato, Gama, Giro, Modo, PedidoBufer, Reanudacion, Senal, Suceso, TipoSenal,
};
use controlador::modulo::Diario;
use controlador::{Avisos, Causa, Con, Fallo};
use nv::interfaz::{InfoPantalla, Paquete, modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Memoria, Temporizador};

pub use memoria::{Bloque, Mapeada, Vram, de_sistema};

/// Lado máximo de una superficie.
pub const LADO_MAXIMO: u32 = 16384;
/// El aviso con que llega el repaso; los de cada chip van por debajo.
pub const AVISO_REPASO: u32 = 255;
/// Cada cuánto se repasa una pantalla que no lee sola su imagen.
const REPASO_MS: u64 = 16;
/// Período de blanqueo que se supone donde no se puede saber.
const CUADRO_NS: i64 = 16_666_667;

/// Una imagen que un chip puede mostrar.
#[derive(Clone, Copy, Debug)]
pub struct Imagen {
    pub bufer: u32,
    /// Dónde está en la memoria de video; `None`, en memoria del sistema.
    pub vram: Option<u64>,
    /// Mapeada en este proceso.
    pub cpu: usize,
    /// Lo que el chip puso al reservarla (`Bloque::propio`).
    pub propio: u32,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub formato: Formato,
}

/// Lo que hay de distinto entre un chip y otro.
pub trait Chip: Send {
    fn nombre(&self) -> String;
    /// Registros, versiones y lo que se sepa, en líneas.
    fn describir(&self, texto: &mut String);
    /// Lado máximo del puntero; `None` si no hay puntero.
    fn cursor_maximo(&self) -> Option<(u32, u32)> {
        None
    }
    /// Entradas de gama por color; 0 si no tiene.
    fn gama_entradas(&self) -> u32 {
        0
    }
    /// Cuántas pantallas a la vez.
    fn pantallas(&self) -> u32 {
        1
    }
    /// Los formatos que muestra (siempre con `Xrgb8888`).
    fn formatos(&self) -> Vec<Formato> {
        alloc::vec![Formato::Xrgb8888, Formato::Argb8888]
    }
    /// Bytes de una línea de una imagen de ese ancho.
    fn paso(&self, ancho: u32, formato: Formato) -> u32 {
        ancho.saturating_mul(formato.bytes()).next_multiple_of(64)
    }
    /// Los búferes de video salen de la memoria del aparato: los de sistema son
    /// memoria común y no se muestran. Con `false`, todos los da el chip y
    /// todos se muestran.
    fn memoria_propia(&self) -> bool {
        true
    }
    /// Un búfer que se pueda mostrar; `forma` son ancho, alto y paso.
    fn reservar(&mut self, forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo>;
    /// Ya nadie lo muestra.
    fn soltar(&mut self, bloque: &Bloque);
    /// La memoria de video entera, para que el núcleo pueda dibujar en ella.
    fn vram(&self) -> Option<&Vram> {
        None
    }

    /// Los conectores, con su presencia de ahora.
    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo>;
    /// El EDID, si el aparato lo da.
    fn edid(&mut self, _conector: u32) -> Result<Vec<u8>, Fallo> {
        Err(Fallo::no_soportado("leer el EDID de esta pantalla"))
    }
    /// Los modos, si no salen del EDID.
    fn modos(&mut self, _conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        Ok(None)
    }
    /// Lo que dejó encendido el firmware, leído sin tocar nada.
    fn firmware(&self) -> Vec<Encendida>;
    /// Si ese modo con esa imagen entra, sin tocar nada.
    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo>;
    /// Enciende la pantalla en ese modo mostrando la imagen.
    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo>;
    /// Cambia solo la imagen (mismo tamaño que el modo).
    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo>;
    fn apagar(&mut self, conector: u32) -> Result<(), Fallo>;
    /// Pone o quita el puntero; `punta` es el punto que señala.
    fn cursor(&mut self, _conector: u32, _forma: Option<(&Imagen, (u32, u32))>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el puntero de la gráfica"))
    }
    fn mover_cursor(&mut self, _conector: u32, _x: i32, _y: i32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el puntero de la gráfica"))
    }
    fn gama(&mut self, _conector: u32, _gama: Option<&Gama>) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("la gama"))
    }
    /// Espera el blanqueo y dice cuándo fue.
    fn vsync(&mut self, _conector: u32) -> Result<i64, Fallo> {
        let ahora = Instante::ahora().como_ns();
        let sigue = (ahora / CUADRO_NS).saturating_add(1).saturating_mul(CUADRO_NS);
        nv::hilo::dormir_hasta(Instante::desde_ns(sigue));
        Ok(sigue)
    }
    /// `true` si la pantalla no lee la imagen sola y hay que mandarle lo que se
    /// escribió en ella.
    fn necesita_repaso(&self) -> bool {
        false
    }
    fn repasar(&mut self, _conector: u32, _imagen: &Imagen) -> Result<(), Fallo> {
        Ok(())
    }
    /// Vuelve a lo que dejó el firmware.
    fn restaurar(&mut self) -> Vec<Fallo>;

    /// Un aviso suyo (una interrupción, una transferencia).
    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        Vec::new()
    }
    /// Cada medio segundo.
    fn vigilar(&mut self) -> Vec<Suceso> {
        Vec::new()
    }
    fn ausente(&self) -> bool {
        false
    }
    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }
    /// `retomado` si hubo que armar de nuevo el aparato.
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        Ok(Reanudacion::default())
    }
}

/// Lo que se puso en una pantalla.
#[derive(Clone, Default)]
struct Puesto {
    modo: Option<Modo>,
    imagen: Option<u32>,
    cursor: Option<FormaCursor>,
    gama: Option<Gama>,
    /// La apagó `Senal::Apagar`.
    apagado: bool,
}

struct Reservado {
    bloque: Bloque,
    forma: Option<(u32, u32, u32, Formato)>,
    /// Memoria del sistema de un chip con memoria propia.
    comun: bool,
}

/// El temporizador del repaso.
struct Repaso {
    reloj: Temporizador,
    avisos: Avisos,
}

impl Repaso {
    fn armar(&self) -> Result<(), Fallo> {
        self.reloj.armar(Instante::ahora().mas(Duracion::desde_ms(REPASO_MS)).plazo(), 1_000_000).con("TemporizadorArmar")?;
        self.avisos.observar(AVISO_REPASO, self.reloj.manija(), senales::VENCIDO, modo_espera::UNA_VEZ)
    }

    fn parar(&self) {
        self.avisos.cancelar(AVISO_REPASO);
        let _ = self.reloj.cancelar();
    }
}

pub struct Marco<C: Chip> {
    chip: C,
    diario: Diario,
    bufers: BTreeMap<u32, Reservado>,
    siguiente: u32,
    puestos: BTreeMap<u32, Puesto>,
    repaso: Option<Repaso>,
    /// Ya se dijo que el repaso falla: no se repite cada cuadro.
    repaso_fallido: bool,
}

fn argumento(texto: String) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// Dos modos que se programan igual.
fn mismo_modo(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.h_total, a.v_total, a.reloj_khz) == (b.ancho, b.alto, b.h_total, b.v_total, b.reloj_khz)
}

impl<C: Chip + 'static> Marco<C> {
    pub fn nuevo(chip: C, mut diario: Diario, avisos: &Avisos) -> Result<Box<dyn ControladorVideo>, Fallo> {
        let repaso = if chip.necesita_repaso() {
            let reloj = Temporizador::crear().con("TemporizadorCrear para el repaso")?;
            Some(Repaso { reloj, avisos: avisos.duplicar()? })
        } else {
            None
        };
        for e in chip.firmware() {
            diario.anotar(format!("el firmware dejó el conector {} en {}×{}", e.conector, e.modo.ancho, e.modo.alto));
        }
        Ok(Box::new(Marco { chip, diario, bufers: BTreeMap::new(), siguiente: 1, puestos: BTreeMap::new(), repaso, repaso_fallido: false }))
    }

    fn imagen(&self, bufer: u32) -> Result<Imagen, Fallo> {
        let r = self.bufers.get(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {}", bufer)))?;
        let (ancho, alto, paso, formato) = r.forma.ok_or_else(|| argumento(format!("el búfer {} no es una imagen", bufer)))?;
        if r.comun {
            return Err(argumento(format!("el búfer {} está en memoria del sistema: la pantalla no lo puede leer", bufer)));
        }
        Ok(Imagen { bufer, vram: r.bloque.vram, cpu: r.bloque.mapa.direccion(), propio: r.bloque.propio, ancho, alto, paso, formato })
    }

    /// Para mostrar en un modo: el formato lo admite el chip y cubre el modo.
    fn para_modo(&self, bufer: u32, modo: &Modo) -> Result<Imagen, Fallo> {
        let i = self.imagen(bufer)?;
        if !self.chip.formatos().contains(&i.formato) {
            return Err(Fallo::no_soportado(&format!("mostrar {:?}", i.formato)));
        }
        if i.ancho < modo.ancho || i.alto < modo.alto {
            return Err(argumento(format!("la imagen mide {}×{} y el modo {}×{}", i.ancho, i.alto, modo.ancho, modo.alto)));
        }
        Ok(i)
    }

    /// El modo de ahora de un conector: el puesto, o el del firmware.
    fn modo_de(&self, conector: u32) -> Option<Modo> {
        match self.puestos.get(&conector) {
            Some(p) if p.apagado => None,
            Some(p) if p.modo.is_some() => p.modo,
            _ => self.chip.firmware().into_iter().find(|e| e.conector == conector).map(|e| e.modo),
        }
    }

    fn plano_principal(c: &CambioPantalla) -> Result<Option<u32>, Fallo> {
        let mut imagen = None;
        for p in &c.planos {
            match (p.plano, &p.estado) {
                (ClasePlano::Primario, Some(e)) => imagen = Some(entero(e)?),
                (ClasePlano::Primario, None) => return Err(Fallo::no_soportado("quitar el plano principal sin apagar la pantalla")),
                (ClasePlano::Superpuesto(_), Some(_)) => return Err(Fallo::no_soportado("un plano superpuesto")),
                (ClasePlano::Superpuesto(_), None) => {}
            }
        }
        Ok(imagen)
    }

    fn revisar(&self, c: &CambioPantalla) -> Result<(), Fallo> {
        let imagen = Self::plano_principal(c)?;
        if c.matriz.as_ref().is_some_and(Option::is_some) || c.variable == Some(true) {
            return Err(Fallo::no_soportado("la matriz de color o la frecuencia variable"));
        }
        let modo = match &c.senal {
            Some(Senal::Encender(e)) => {
                if !matches!(e.bits, 0 | 8) || e.hdr.is_some() {
                    return Err(Fallo::no_soportado("más de 8 bits por color o HDR"));
                }
                let bufer = imagen
                    .or_else(|| self.puestos.get(&c.conector).and_then(|p| p.imagen))
                    .ok_or_else(|| argumento(String::from("encender una pantalla pide qué mostrar en el plano principal")))?;
                let i = self.para_modo(bufer, &e.modo)?;
                self.chip.comprobar(c.conector, &e.modo, &i)?;
                Some(e.modo)
            }
            Some(Senal::Apagar) => {
                if imagen.is_some() || c.cursor.is_some() || c.gama.is_some() {
                    return Err(argumento(String::from("una pantalla que se apaga no cambia nada más")));
                }
                return Ok(());
            }
            None => self.modo_de(c.conector),
        };
        let Some(modo) = modo else {
            return Err(Fallo::nuevo(Causa::Sistema(nv::Error::EstadoIncorrecto), format!("el conector {} no está encendido", c.conector)));
        };
        if let Some(b) = imagen {
            self.para_modo(b, &modo)?;
        }
        if let Some(Some(f)) = &c.cursor {
            let i = self.imagen(f.bufer)?;
            let Some((ancho, alto)) = self.chip.cursor_maximo() else { return Err(Fallo::no_soportado("el puntero de la gráfica")) };
            if i.ancho > ancho || i.alto > alto || f.punta.0 >= i.ancho || f.punta.1 >= i.alto {
                return Err(argumento(format!("puntero de {}×{} con punta {:?}; el máximo es {}×{}", i.ancho, i.alto, f.punta, ancho, alto)));
            }
        }
        if let Some(Some(g)) = &c.gama {
            let n = self.chip.gama_entradas() as usize;
            if n == 0 || g.rojo.len() != n || g.verde.len() != n || g.azul.len() != n {
                return Err(Fallo::no_soportado("esa curva de gama"));
            }
        }
        Ok(())
    }

    /// Lleva una pantalla a lo que diga `p`; `antes` es lo que había.
    fn poner(&mut self, conector: u32, p: &Puesto, antes: &Puesto) -> Result<(), Fallo> {
        if p.apagado {
            return if antes.apagado { Ok(()) } else { self.chip.apagar(conector) };
        }
        let modo_cambia = antes.apagado || p.modo.is_some() && !p.modo.zip(antes.modo).is_some_and(|(a, b)| mismo_modo(&a, &b));
        if let Some(bufer) = p.imagen {
            let imagen = self.imagen(bufer)?;
            if modo_cambia {
                let modo = p.modo.or_else(|| self.modo_de(conector)).ok_or_else(|| argumento(String::from("no hay un modo que poner")))?;
                self.chip.encender(conector, &modo, &imagen)?;
            } else if antes.imagen != p.imagen {
                self.chip.mostrar(conector, &imagen)?;
            }
        }
        if p.cursor != antes.cursor || modo_cambia && p.cursor.is_some() {
            match p.cursor {
                Some(f) => {
                    let imagen = self.imagen(f.bufer)?;
                    self.chip.cursor(conector, Some((&imagen, f.punta)))?;
                }
                None => self.chip.cursor(conector, None)?,
            }
        }
        if p.gama != antes.gama || modo_cambia && p.gama.is_some() {
            self.chip.gama(conector, p.gama.as_ref())?;
        }
        Ok(())
    }

    fn pedido(&self, c: &CambioPantalla) -> Result<(Puesto, Puesto), Fallo> {
        let antes = self.puestos.get(&c.conector).cloned().unwrap_or_default();
        let mut p = antes.clone();
        match &c.senal {
            Some(Senal::Encender(e)) => {
                p.modo = Some(e.modo);
                p.apagado = false;
            }
            Some(Senal::Apagar) => {
                p = Puesto { apagado: true, ..Puesto::default() };
                return Ok((antes, p));
            }
            None => {}
        }
        if let Some(b) = Self::plano_principal(c)? {
            p.imagen = Some(b);
        }
        if let Some(f) = c.cursor {
            p.cursor = f;
        }
        if let Some(g) = &c.gama {
            p.gama = g.clone();
        }
        Ok((antes, p))
    }

    /// Lo que la pantalla muestra y hay que mandarle.
    fn repasar(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        let vistas: Vec<(u32, u32)> =
            self.puestos.iter().filter(|(_, p)| !p.apagado).filter_map(|(c, p)| p.imagen.map(|i| (*c, i))).collect();
        for (conector, bufer) in vistas {
            let r = self.imagen(bufer).and_then(|i| self.chip.repasar(conector, &i));
            if let Err(f) = r {
                if !self.repaso_fallido {
                    self.repaso_fallido = true;
                    let texto = format!("FALLO al mandar la imagen al conector {}: {}", conector, f);
                    self.diario.avisar(texto.clone());
                    sucesos.push(Suceso::Aviso(texto));
                }
            }
        }
        sucesos
    }

    fn armar_repaso(&mut self) {
        let Some(r) = &self.repaso else { return };
        // Sin nada a la vista no se despierta a la máquina.
        if !self.puestos.values().any(|p| !p.apagado && p.imagen.is_some()) {
            r.parar();
            return;
        }
        if let Err(f) = r.armar() {
            self.diario.avisar(format!("FALLO sin repaso periódico: {}", f));
        }
    }
}

/// El plano principal entero y sin transformar: es lo único que hacen estos chips.
fn entero(e: &EstadoPlano) -> Result<u32, Fallo> {
    if e.origen.is_some() || e.destino.is_some() || e.alfa != 255 || e.giro != Giro::Ninguno {
        return Err(Fallo::no_soportado("recortar, mover, girar o transparentar el plano principal"));
    }
    Ok(e.bufer)
}

impl<C: Chip + 'static> Comun for Marco<C> {
    fn describir(&self) -> String {
        let mut s = format!("{}\n", self.chip.nombre());
        self.chip.describir(&mut s);
        s.push_str(&format!("{} búferes\n", self.bufers.len()));
        if let Some(v) = self.chip.vram() {
            s.push_str(&format!("memoria de video: {} bytes, {} libres, {} del firmware\n", v.total(), v.libre(), v.reservado()));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.chip.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Some(r) = &self.repaso {
            r.parar();
        }
        self.chip.suspender()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.chip.reanudar()?;
        if r.retomado {
            // El servicio vuelve a poner el modo y la imagen.
            self.puestos.clear();
        }
        self.repaso_fallido = false;
        self.armar_repaso();
        Ok(r)
    }
}

impl<C: Chip + 'static> ControladorVideo for Marco<C> {
    fn grafica(&self) -> String {
        self.chip.nombre()
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            pantallas: self.chip.pantallas(),
            cursor: self.chip.cursor_maximo(),
            lado_maximo: LADO_MAXIMO,
            formatos: self.chip.formatos(),
            gama: self.chip.gama_entradas(),
            bits: 8,
            muestra_sistema: !self.chip.memoria_propia(),
            ..Capacidades::default()
        }
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        self.chip.conectores()
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.chip.edid(conector)
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        self.chip.modos(conector)
    }

    fn encendidas(&self) -> Vec<Encendida> {
        let mut lista: Vec<Encendida> = self.chip.firmware().into_iter().filter(|e| !self.puestos.contains_key(&e.conector)).collect();
        for (&conector, p) in &self.puestos {
            let Some(modo) = p.modo.filter(|_| !p.apagado) else {
                if !p.apagado {
                    lista.extend(self.chip.firmware().into_iter().filter(|e| e.conector == conector));
                }
                continue;
            };
            lista.push(Encendida { conector, modo, senal: TipoSenal::Virtual, reloj_khz: modo.reloj_khz, superficie: None });
        }
        lista.sort_by_key(|e| e.conector);
        lista
    }

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (forma, bytes) = match &pedido.forma {
            Some(Forma { ancho, alto, formato }) => {
                if *ancho == 0 || *alto == 0 || *ancho > LADO_MAXIMO || *alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {}", ancho, alto, LADO_MAXIMO)));
                }
                if !matches!(formato, Formato::Xrgb8888 | Formato::Argb8888 | Formato::Xrgb2101010) && !self.chip.formatos().contains(formato) {
                    return Err(Fallo::no_soportado(&format!("una superficie {:?}", formato)));
                }
                let paso = self.chip.paso(*ancho, *formato);
                (Some((*ancho, *alto, paso, *formato)), u64::from(paso) * u64::from(*alto))
            }
            None => (None, pedido.bytes),
        };
        let comun = pedido.donde == Donde::Sistema && self.chip.memoria_propia();
        let bloque = if comun { de_sistema(bytes)? } else { self.chip.reservar(forma, bytes)? };
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        let rebanada = bloque.memoria.clonar(nv::interfaz::CLON_REBANADA, 0, bloque.largo).con("MemoriaClonar")?;
        let largo = bloque.largo;
        let direccion = bloque.vram.unwrap_or(0);
        self.bufers.insert(id, Reservado { bloque, forma, comun });
        Ok(BuferCreado { id, paso: forma.map_or(0, |f| f.2), bytes: largo, direccion, memoria: rebanada })
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        let r = self.bufers.remove(&bufer).ok_or_else(|| argumento(format!("no existe el búfer {}", bufer)))?;
        // Lo que ya no existe no se puede reponer.
        for p in self.puestos.values_mut() {
            p.imagen = p.imagen.filter(|b| *b != bufer);
            p.cursor = p.cursor.filter(|c| c.bufer != bufer);
        }
        if !r.comun {
            self.chip.soltar(&r.bloque);
        }
        Ok(())
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        let desde = self.bufers.get(&bufer)?.bloque.vram?;
        Some((self.chip.vram()?.memoria(), desde))
    }

    fn memoria(&self) -> EstadoMemoria {
        let sistema = self.bufers.values().filter(|r| r.bloque.vram.is_none()).map(|r| r.bloque.largo).fold(0, u64::saturating_add);
        match self.chip.vram() {
            Some(v) => EstadoMemoria { video: v.total(), visible: v.total(), video_libre: v.libre(), sistema },
            None => EstadoMemoria { sistema, ..EstadoMemoria::default() },
        }
    }

    fn tomar_pantalla(&mut self, _firmware: &Memoria, _info: &InfoPantalla) -> Result<(), Fallo> {
        Ok(())
    }

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        cambios.iter().try_for_each(|c| self.revisar(c))
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if matches!(cuando, Cuando::ConAviso(_) | Cuando::Inmediato) {
            return Err(Fallo::no_soportado("elegir cuándo entra un cambio"));
        }
        self.comprobar(cambios)?;
        if cuando == Cuando::EnVsync {
            if let Some(c) = cambios.first() {
                self.chip.vsync(c.conector)?;
            }
        }
        let mut hechos: Vec<(u32, Puesto, Puesto)> = Vec::new();
        for c in cambios {
            let (antes, nuevo) = self.pedido(c)?;
            let r = self.poner(c.conector, &nuevo, &antes);
            if let Err(mut fallo) = r {
                // Se deshace, incluido el que falló a medias.
                hechos.push((c.conector, antes, nuevo));
                for (conector, antes, nuevo) in hechos.iter().rev() {
                    // Sin modo propio, lo de antes es lo que dejó el firmware.
                    let r = if antes.modo.is_none() && !antes.apagado {
                        self.chip.restaurar().into_iter().next().map_or(Ok(()), Err)
                    } else {
                        self.poner(*conector, antes, nuevo)
                    };
                    if let Err(f) = r {
                        fallo.texto.push_str(&format!("; y no se pudo volver al conector {} de antes: {}", conector, f));
                    }
                }
                return Err(fallo);
            }
            self.puestos.insert(c.conector, nuevo.clone());
            hechos.push((c.conector, antes, nuevo));
        }
        if self.repaso.is_some() {
            let avisos = self.repasar();
            self.armar_repaso();
            if let Some(Suceso::Aviso(t)) = avisos.into_iter().next() {
                return Err(Fallo::protocolo(t));
            }
        }
        Ok(())
    }

    /// El que no tiene blanqueo real ya cambió al volver de `aplicar`; el que sí,
    /// cambia en el siguiente.
    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        self.chip.vsync(conector).map(drop)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        self.chip.mover_cursor(conector, x, y)
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        self.chip.vsync(conector)
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        if let Some(r) = &self.repaso {
            r.parar();
        }
        self.puestos.clear();
        self.chip.restaurar()
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        if numero == AVISO_REPASO && self.repaso.is_some() {
            let sucesos = self.repasar();
            self.armar_repaso();
            return sucesos;
        }
        self.chip.atender(numero, paquete)
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        self.chip.vigilar()
    }
}

// --- Modos de una pantalla virtual --------------------------------------------------------

/// Los tamaños que se ofrecen en una pantalla virtual.
const TAMANOS: [(u32, u32); 16] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 720),
    (1280, 800),
    (1280, 1024),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1600, 1200),
    (1680, 1050),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (3840, 2160),
];

/// Un modo de `ancho`×`alto` a 60 Hz. La fórmula CVT redondea el ancho a 8: se
/// conserva el pedido.
pub fn modo_virtual(ancho: u32, alto: u32, preferido: bool) -> Modo {
    let mut m = pantalla::tiempos::cvt(ancho, alto, 60_000, false);
    m.ancho = ancho;
    m.alto = alto;
    m.preferido = preferido;
    m
}

/// Los modos de una pantalla virtual: los corrientes que quepan en `tope` y en
/// `bytes` de una imagen, y `preferido` primero (aunque no sea corriente).
pub fn modos_virtuales(tope: (u32, u32), bytes: u64, preferido: Option<(u32, u32)>) -> Vec<Modo> {
    let cabe = |(a, h): (u32, u32)| a > 0 && h > 0 && a <= tope.0 && h <= tope.1 && u64::from(a) * u64::from(h) * 4 <= bytes;
    let preferido = preferido.filter(|p| cabe(*p));
    let mut lista: Vec<Modo> = preferido.map(|(a, h)| modo_virtual(a, h, true)).into_iter().collect();
    lista.extend(TAMANOS.iter().filter(|t| cabe(**t) && Some(**t) != preferido).map(|&(a, h)| modo_virtual(a, h, false)));
    lista
}

/// El conector `id` de una pantalla virtual.
pub fn conector_virtual(id: u32, conectado: bool) -> EstadoConector {
    EstadoConector { id, tipo: controlador::familias::video::TipoConector::Virtual, conectado, rama: None, brillo: false }
}

/// Lo que dejó encendido el firmware en una pantalla virtual.
pub fn encendida_virtual(conector: u32, ancho: u32, alto: u32) -> Encendida {
    let modo = modo_virtual(ancho, alto, true);
    Encendida { conector, modo, senal: TipoSenal::Virtual, reloj_khz: modo.reloj_khz, superficie: None }
}

/// El registro PCI de identificación y revisión: fabricante, aparato y revisión.
pub fn identidad_pci(aparato: &nv::Aparato) -> Result<(u16, u16, u8), Fallo> {
    let id = aparato.config_leer(0, 4).con("AparatoConfigLeer(identificador)")? as u32;
    let revision = aparato.config_leer(8, 1).con("AparatoConfigLeer(revisión)")? as u8;
    Ok((id as u16, (id >> 16) as u16, revision))
}

/// Deja encendido el acceso por puertos y memoria, sin tocar lo demás de la orden.
pub fn habilitar_memoria(aparato: &nv::Aparato) -> Result<(), Fallo> {
    let orden = aparato.config_leer(4, 2).con("AparatoConfigLeer(orden)")? as u32;
    aparato.config_escribir(4, 2, u64::from(orden | 3)).con("AparatoConfigEscribir(orden)")
}

// --- Lo que cambió en una imagen ----------------------------------------------------------

/// Un rectángulo de píxeles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cambio {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// La copia de lo último mandado a una pantalla, para mandar solo lo que cambió.
#[derive(Default)]
pub struct Sombra {
    pixeles: Vec<u32>,
    ancho: u32,
    alto: u32,
}

impl Sombra {
    /// La próxima vez se manda todo.
    pub fn olvidar(&mut self) {
        self.pixeles = Vec::new();
    }

    /// Mira las líneas de `imagen` contra lo anterior, entrega a `linea` cada
    /// una que cambió (número y píxeles XRGB8888 de `ancho`) y dice el
    /// rectángulo que las cubre.
    pub fn cambios(&mut self, imagen: &Imagen, ancho: u32, alto: u32, mut linea: impl FnMut(u32, &[u32])) -> Option<Cambio> {
        let (ancho, alto) = (ancho.min(imagen.ancho), alto.min(imagen.alto));
        let puntos = ancho as usize;
        let todo = self.pixeles.len() != puntos * alto as usize || (self.ancho, self.alto) != (ancho, alto);
        if todo {
            self.pixeles = alloc::vec![0; puntos * alto as usize];
            (self.ancho, self.alto) = (ancho, alto);
        }
        if puntos == 0 {
            return None;
        }
        let mut leida = alloc::vec![0u32; puntos];
        let (mut x0, mut x1, mut y0, mut y1) = (puntos, 0usize, alto, 0u32);
        for (y, vieja) in (0..alto).zip(self.pixeles.chunks_exact_mut(puntos)) {
            let origen = (imagen.cpu + y as usize * imagen.paso as usize) as *const u32;
            for (x, p) in leida.iter_mut().enumerate() {
                // SEGURIDAD: `x < ancho <= imagen.ancho` e `y < alto <= imagen.alto`
                // caen dentro del búfer mapeado. Quien dibuja puede estar
                // escribiendo: cada punto se lee una vez.
                *p = unsafe { origen.add(x).read_volatile() };
            }
            if !todo && vieja == leida.as_slice() {
                continue;
            }
            let primero = if todo { 0 } else { vieja.iter().zip(&leida).position(|(a, b)| a != b).unwrap_or(0) };
            let ultimo = if todo { puntos - 1 } else { vieja.iter().zip(&leida).rposition(|(a, b)| a != b).unwrap_or(puntos - 1) };
            (x0, x1, y0, y1) = (x0.min(primero), x1.max(ultimo), y0.min(y), y1.max(y));
            vieja.copy_from_slice(&leida);
            linea(y, &leida);
        }
        (y0 <= y1 && x0 <= x1).then(|| Cambio { x: x0 as u32, y: y0, ancho: (x1 - x0) as u32 + 1, alto: y1 - y0 + 1 })
    }
}

/// Los bytes de una línea de píxeles.
pub fn bytes_de(linea: &[u32]) -> &[u8] {
    // SEGURIDAD: cualquier `u32` son cuatro bytes válidos y el largo es el mismo.
    unsafe { core::slice::from_raw_parts(linea.as_ptr().cast(), linea.len() * 4) }
}
