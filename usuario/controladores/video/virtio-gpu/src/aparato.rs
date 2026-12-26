//! Las órdenes de la gráfica. Cada imagen del cliente vive en memoria del
//! sistema y tiene un recurso del anfitrión con esas páginas detrás: un recurso
//! 2D al que se copia lo que cambia o, si el aparato los ofrece, un «blob» que
//! el anfitrión lee directamente.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::Avisos;
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::video::{Encendida, EstadoConector, Formato, Modo, Reanudacion, Suceso};
use controlador::pci::dma::Fijada;
use controlador::pci::{Coherente, Dma};
use controlador::{Causa, Con, Fallo};
use video_marco::{Bloque, Chip, Imagen, conector_virtual, de_sistema, modos_virtuales};

use crate::cola::{Cola, Parte};

// Características.
const F_EDID: u64 = 1 << 1;
const F_BLOB: u64 = 1 << 3;

// Órdenes.
const INFO_PANTALLAS: u32 = 0x100;
const CREAR_2D: u32 = 0x101;
const SOLTAR_RECURSO: u32 = 0x102;
const FIJAR_SALIDA: u32 = 0x103;
const VOLCAR: u32 = 0x104;
const PASAR_AL_ANFITRION: u32 = 0x105;
const PONER_PAGINAS: u32 = 0x106;
const PEDIR_EDID: u32 = 0x10a;
const CREAR_BLOB: u32 = 0x10c;
const FIJAR_SALIDA_BLOB: u32 = 0x10d;
const PUNTERO_FORMA: u32 = 0x300;
const PUNTERO_MOVER: u32 = 0x301;

const BIEN: u32 = 0x1100;
const BIEN_PANTALLAS: u32 = 0x1101;
const BIEN_EDID: u32 = 0x1104;

const B8G8R8A8: u32 = 1;
const B8G8R8X8: u32 = 2;
const BLOB_DEL_HUESPED: u32 = 1;
const BLOB_COMPARTIBLE: u32 = 2;

const SALIDAS_MAXIMAS: usize = 16;
const CABECERA: usize = 24;
const PUNTERO_LADO: u32 = 64;
/// La respuesta más larga (el EDID).
const RESPUESTA: usize = CABECERA + 8 + 1024;

const AVISO_CONTROL: u32 = 1;
const AVISO_PUNTERO: u32 = 2;
const AVISO_CONFIG: u32 = 3;

/// Un recurso de imagen y lo que hace falta para volver a crearlo.
struct Recurso {
    paginas: Fijada,
    ancho: u32,
    alto: u32,
    largo: u64,
    creado: bool,
}

#[derive(Clone, Copy, Default)]
struct Salida {
    modo: Option<(u32, u32)>,
    recurso: u32,
}

/// Las colas y los búferes fijos de las órdenes.
struct Enlace {
    control: Cola,
    puntero: Cola,
    pedido: Coherente,
    respuesta: Coherente,
}

pub struct Gpu {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    enlace: Enlace,
    edid: bool,
    blob: bool,
    salidas: Vec<Salida>,
    recursos: BTreeMap<u32, Recurso>,
    siguiente: u32,
    puntero: Coherente,
    puntero_creado: bool,
    punta: (u32, u32),
    /// El aparato se reinició: hay que volver a negociar antes de usarlo.
    parada: bool,
}

/// Negocia, arma las dos colas y pone el aparato en marcha.
fn arrancar(aparato: &dyn AparatoVirtio, dma: &Dma, avisos: &Avisos) -> Result<(Enlace, bool, bool), Fallo> {
    aparato.reiniciar()?;
    let aceptadas = aparato.ofrece() & (F_EDID | F_BLOB);
    aparato.aceptar(aceptadas)?;
    let control = Cola::nueva(aparato, dma, 0, avisos, AVISO_CONTROL)?;
    let puntero = Cola::nueva(aparato, dma, 1, avisos, AVISO_PUNTERO)?;
    aparato.avisar_config(avisos, AVISO_CONFIG)?;
    let enlace = Enlace { control, puntero, pedido: dma.coherente(4096)?, respuesta: dma.coherente(4096)? };
    aparato.listo()?;
    Ok((enlace, aceptadas & F_EDID != 0, aceptadas & F_BLOB != 0))
}

/// Una orden: cabecera de 24 bytes y palabras de 32 bits.
fn orden(tipo: u32, palabras: &[u32]) -> Vec<u8> {
    let mut d = Vec::with_capacity(CABECERA + palabras.len() * 4);
    d.extend_from_slice(&tipo.to_le_bytes());
    d.resize(CABECERA, 0);
    for p in palabras {
        d.extend_from_slice(&p.to_le_bytes());
    }
    d
}

fn palabra(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

impl Gpu {
    pub fn nueva(aparato: Box<dyn AparatoVirtio>, avisos: &Avisos) -> Result<Gpu, Fallo> {
        let avisos = avisos.duplicar()?;
        let dma = aparato.dma()?;
        let (enlace, edid, blob) = arrancar(&*aparato, &dma, &avisos)?;
        let mut n = [0u8; 4];
        aparato.leer_config(8, &mut n)?;
        let salidas = (u32::from_le_bytes(n) as usize).clamp(1, SALIDAS_MAXIMAS);
        let puntero = dma.coherente((PUNTERO_LADO * PUNTERO_LADO * 4) as usize)?;
        Ok(Gpu {
            aparato,
            dma,
            avisos,
            enlace,
            edid,
            blob,
            salidas: alloc::vec![Salida::default(); salidas],
            recursos: BTreeMap::new(),
            // El 0 quiere decir «ninguno» y el 1 es el del puntero.
            siguiente: 2,
            puntero,
            puntero_creado: false,
            punta: (0, 0),
            parada: false,
        })
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        if !self.parada {
            return Ok(());
        }
        let (enlace, edid, blob) = arrancar(&*self.aparato, &self.dma, &self.avisos)?;
        self.enlace = enlace;
        self.edid = edid;
        self.blob = blob;
        self.parada = false;
        Ok(())
    }

    /// Manda una orden y devuelve la respuesta si es del tipo esperado.
    fn pedir(&mut self, datos: &[u8], espera: u32) -> Result<Vec<u8>, Fallo> {
        self.despertar()?;
        // Las listas de páginas largas van en un bloque aparte.
        let aparte = if datos.len() > self.enlace.pedido.largo() { Some(self.dma.coherente(datos.len())?) } else { None };
        let pedido = aparte.as_ref().unwrap_or(&self.enlace.pedido);
        pedido.copiar_a(0, datos);
        let parte = Parte { bus: pedido.bus(), largo: datos.len() as u32 };
        let respuesta = Parte { bus: self.enlace.respuesta.bus(), largo: RESPUESTA as u32 };
        self.enlace.respuesta.escribir(0, 0u32);
        let r = self.enlace.control.pedir(&*self.aparato, parte, Some(respuesta));
        if r.is_err() {
            // El aparato puede estar leyendo todavía el bloque: no se suelta.
            core::mem::forget(aparte);
        }
        r?;
        let mut vuelta = alloc::vec![0u8; RESPUESTA];
        self.enlace.respuesta.copiar_de(0, &mut vuelta);
        let tipo = palabra(&vuelta, 0);
        if tipo != espera {
            return Err(Fallo::protocolo(format!("la gráfica virtio contestó {:#x} a la orden {:#x}", tipo, palabra(datos, 0))));
        }
        Ok(vuelta)
    }

    fn mandar(&mut self, tipo: u32, palabras: &[u32]) -> Result<(), Fallo> {
        self.pedir(&orden(tipo, palabras), BIEN).map(drop)
    }

    fn mandar_puntero(&mut self, tipo: u32, salida: u32, x: i32, y: i32, recurso: u32) -> Result<(), Fallo> {
        self.despertar()?;
        let datos = orden(tipo, &[salida, x as u32, y as u32, 0, recurso, self.punta.0, self.punta.1, 0]);
        self.enlace.pedido.copiar_a(0, &datos);
        let parte = Parte { bus: self.enlace.pedido.bus(), largo: datos.len() as u32 };
        self.enlace.puntero.pedir(&*self.aparato, parte, None)
    }

    /// Las entradas (dirección y largo) de las páginas de un recurso.
    fn entradas(paginas: &Fijada, largo: u64) -> Vec<u32> {
        let mut palabras = Vec::new();
        let mut queda = largo;
        for t in paginas.tramos() {
            let n = (t.largo as u64).min(queda);
            if n == 0 {
                break;
            }
            queda -= n;
            palabras.extend_from_slice(&[t.bus as u32, (t.bus >> 32) as u32, n as u32, 0]);
        }
        palabras
    }

    /// Crea en el anfitrión el recurso de un búfer, si no está.
    fn crear(&mut self, id: u32) -> Result<(), Fallo> {
        self.despertar()?;
        let blob = self.blob;
        let Some(r) = self.recursos.get(&id) else {
            return Err(Fallo::nuevo(Causa::Argumento, "la imagen no tiene recurso en la gráfica"));
        };
        if r.creado {
            return Ok(());
        }
        let entradas = Gpu::entradas(&r.paginas, r.largo);
        let cuantas = (entradas.len() / 4) as u32;
        let (ancho, alto, largo) = (r.ancho, r.alto, r.largo);
        if blob {
            let mut p = alloc::vec![id, BLOB_DEL_HUESPED, BLOB_COMPARTIBLE, cuantas, 0, 0, largo as u32, (largo >> 32) as u32];
            p.extend(entradas);
            self.mandar(CREAR_BLOB, &p)?;
        } else {
            self.mandar(CREAR_2D, &[id, B8G8R8X8, ancho, alto])?;
            let mut p = alloc::vec![id, cuantas];
            p.extend(entradas);
            if let Err(f) = self.mandar(PONER_PAGINAS, &p) {
                let _ = self.mandar(SOLTAR_RECURSO, &[id, 0]);
                return Err(f);
            }
        }
        if let Some(r) = self.recursos.get_mut(&id) {
            r.creado = true;
        }
        Ok(())
    }

    /// Lleva la imagen entera a la pantalla. No se sabe qué cambió el cliente
    /// sin leer toda la imagen; copiarla la hace el anfitrión.
    fn volcar(&mut self, recurso: u32, ancho: u32, alto: u32) -> Result<(), Fallo> {
        if !self.blob {
            self.mandar(PASAR_AL_ANFITRION, &[0, 0, ancho, alto, 0, 0, recurso, 0])?;
        }
        self.mandar(VOLCAR, &[0, 0, ancho, alto, recurso, 0])
    }

    fn fijar_salida(&mut self, i: u32, ancho: u32, alto: u32, imagen: &Imagen) -> Result<(), Fallo> {
        let id = imagen.propio;
        self.crear(id)?;
        if self.blob {
            let p = [0, 0, ancho, alto, i, id, imagen.ancho, imagen.alto, B8G8R8X8, 0, imagen.paso, 0, 0, 0, 0, 0, 0, 0];
            self.mandar(FIJAR_SALIDA_BLOB, &p)?;
        } else {
            self.mandar(FIJAR_SALIDA, &[0, 0, ancho, alto, i, id])?;
        }
        if let Some(s) = self.salidas.get_mut(i as usize) {
            *s = Salida { modo: Some((ancho, alto)), recurso: id };
        }
        self.volcar(id, ancho, alto)
    }

    fn indice(&self, conector: u32) -> Result<usize, Fallo> {
        let i = conector as usize;
        if i < self.salidas.len() { Ok(i) } else { Err(Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", conector))) }
    }

    /// Qué salidas están puestas en el anfitrión y de qué tamaño.
    fn informacion(&mut self) -> Result<Vec<Option<(u32, u32)>>, Fallo> {
        let r = self.pedir(&orden(INFO_PANTALLAS, &[]), BIEN_PANTALLAS)?;
        Ok((0..self.salidas.len())
            .map(|i| {
                // Rectángulo (x, y, ancho, alto), puesta y banderas.
                let en = CABECERA + i * 24;
                (palabra(&r, en + 16) != 0).then(|| (palabra(&r, en + 8), palabra(&r, en + 12)))
            })
            .collect())
    }
}

impl Chip for Gpu {
    fn nombre(&self) -> String {
        String::from("virtio-gpu")
    }

    fn describir(&self, texto: &mut String) {
        texto.push_str(&format!("{} salidas; EDID: {}; blobs: {}; {} recursos\n", self.salidas.len(), self.edid, self.blob, self.recursos.len()));
    }

    fn cursor_maximo(&self) -> Option<(u32, u32)> {
        Some((PUNTERO_LADO, PUNTERO_LADO))
    }

    fn pantallas(&self) -> u32 {
        self.salidas.len() as u32
    }

    fn paso(&self, ancho: u32, formato: Formato) -> u32 {
        // Un recurso 2D no lleva paso: sus líneas van seguidas.
        ancho.saturating_mul(formato.bytes())
    }

    fn memoria_propia(&self) -> bool {
        false
    }

    fn reservar(&mut self, forma: Option<(u32, u32, u32, Formato)>, bytes: u64) -> Result<Bloque, Fallo> {
        let mut bloque = de_sistema(bytes)?;
        if let Some((ancho, alto, paso, formato)) = forma {
            if formato.bytes() == 4 && u64::from(paso) == u64::from(ancho) * 4 {
                let paginas = self.dma.fijar(&bloque.memoria, 0, bloque.largo as usize, nv::interfaz::mapeo::LEER)?;
                let id = self.siguiente;
                self.siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de recurso"))?;
                self.recursos.insert(id, Recurso { paginas, ancho, alto, largo: bloque.largo as u64, creado: false });
                bloque.propio = id;
            }
        }
        Ok(bloque)
    }

    fn soltar(&mut self, bloque: &Bloque) {
        let id = bloque.propio;
        let Some(r) = self.recursos.remove(&id) else { return };
        if r.creado && !self.parada && self.mandar(SOLTAR_RECURSO, &[id, 0]).is_err() {
            // El anfitrión puede seguir leyendo esas páginas: quedan fijadas.
            core::mem::forget(r);
        }
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        let puestas = self.informacion()?;
        Ok(puestas.iter().enumerate().map(|(i, p)| conector_virtual(i as u32, p.is_some())).collect())
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.indice(conector)?;
        if !self.edid {
            return Err(Fallo::no_soportado("esta gráfica virtio no da EDID"));
        }
        let r = self.pedir(&orden(PEDIR_EDID, &[conector, 0]), BIEN_EDID)?;
        let largo = (palabra(&r, CABECERA) as usize).min(1024);
        let edid = r.get(CABECERA + 8..CABECERA + 8 + largo).ok_or_else(|| Fallo::protocolo("EDID cortado"))?;
        Ok(edid.to_vec())
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let i = self.indice(conector)?;
        // El tamaño que el anfitrión pide es el de su ventana: va primero,
        // esté o no en el EDID.
        let preferido = self.informacion()?.get(i).copied().flatten();
        Ok(Some(modos_virtuales((16384, 16384), u64::MAX, preferido)))
    }

    fn firmware(&self) -> Vec<Encendida> {
        Vec::new()
    }

    fn comprobar(&self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.indice(conector)?;
        if modo.ancho == 0 || modo.alto == 0 || modo.ancho > imagen.ancho || modo.alto > imagen.alto {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la imagen no cubre el modo {}×{}", modo.ancho, modo.alto)));
        }
        if !self.recursos.contains_key(&imagen.propio) {
            return Err(Fallo::nuevo(Causa::Argumento, "la imagen tiene que ser de 32 bits y con líneas seguidas"));
        }
        Ok(())
    }

    fn encender(&mut self, conector: u32, modo: &Modo, imagen: &Imagen) -> Result<(), Fallo> {
        self.comprobar(conector, modo, imagen)?;
        self.fijar_salida(conector, modo.ancho, modo.alto, imagen)
    }

    fn mostrar(&mut self, conector: u32, imagen: &Imagen) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let Some((ancho, alto)) = self.salidas.get(i).and_then(|s| s.modo) else { return Ok(()) };
        self.fijar_salida(conector, ancho, alto, imagen)
    }

    fn apagar(&mut self, conector: u32) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        if let Some(s) = self.salidas.get_mut(i) {
            *s = Salida::default();
        }
        self.mandar(FIJAR_SALIDA, &[0, 0, 0, 0, conector, 0])
    }

    fn cursor(&mut self, conector: u32, forma: Option<(&Imagen, (u32, u32))>) -> Result<(), Fallo> {
        self.indice(conector)?;
        let Some((imagen, punta)) = forma else {
            self.punta = (0, 0);
            return self.mandar_puntero(PUNTERO_FORMA, conector, 0, 0, 0);
        };
        if imagen.ancho > PUNTERO_LADO || imagen.alto > PUNTERO_LADO {
            return Err(Fallo::nuevo(Causa::Argumento, format!("puntero de {}×{}", imagen.ancho, imagen.alto)));
        }
        let lado = PUNTERO_LADO as usize;
        for y in 0..lado {
            for x in 0..lado {
                let dentro = x < imagen.ancho as usize && y < imagen.alto as usize;
                let origen = (imagen.cpu + y * imagen.paso as usize) as *const u32;
                // SEGURIDAD: solo se lee dentro de la imagen mapeada.
                let p = if dentro { unsafe { origen.add(x).read_volatile() } } else { 0 };
                self.puntero.escribir((y * lado + x) * 4, p);
            }
        }
        // El recurso del puntero es el 1.
        if !self.puntero_creado {
            self.mandar(CREAR_2D, &[1, B8G8R8A8, PUNTERO_LADO, PUNTERO_LADO])?;
            let bus = self.puntero.bus();
            self.mandar(PONER_PAGINAS, &[1, 1, bus as u32, (bus >> 32) as u32, PUNTERO_LADO * PUNTERO_LADO * 4, 0])?;
            self.puntero_creado = true;
        }
        self.mandar(PASAR_AL_ANFITRION, &[0, 0, PUNTERO_LADO, PUNTERO_LADO, 0, 0, 1, 0])?;
        self.punta = punta;
        self.mandar_puntero(PUNTERO_FORMA, conector, 0, 0, 1)
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        self.indice(conector)?;
        // El aparato quiere la esquina; (`x`, `y`) es la punta.
        let x = x.saturating_sub_unsigned(self.punta.0);
        let y = y.saturating_sub_unsigned(self.punta.1);
        self.mandar_puntero(PUNTERO_MOVER, conector, x, y, 1)
    }

    fn necesita_repaso(&self) -> bool {
        true
    }

    fn repasar(&mut self, conector: u32, _imagen: &Imagen) -> Result<(), Fallo> {
        let i = self.indice(conector)?;
        let Some(s) = self.salidas.get(i).copied() else { return Ok(()) };
        let Some((ancho, alto)) = s.modo else { return Ok(()) };
        self.volcar(s.recurso, ancho, alto)
    }

    fn atender(&mut self, numero: u32, _paquete: &nv::interfaz::Paquete) -> Vec<Suceso> {
        match numero {
            AVISO_CONTROL => {
                let _ = self.aparato.confirmar(0);
                Vec::new()
            }
            AVISO_PUNTERO => {
                let _ = self.aparato.confirmar(1);
                Vec::new()
            }
            AVISO_CONFIG => {
                let mut sucesos = Vec::new();
                let mut e = [0u8; 4];
                // Bit 0: cambiaron las pantallas.
                if self.aparato.leer_config(0, &mut e).is_ok() && e[0] & 1 != 0 {
                    match self.aparato.escribir_config(4, &1u32.to_le_bytes()) {
                        Ok(()) => sucesos.push(Suceso::Conectores),
                        Err(f) => sucesos.push(Suceso::Aviso(format!("virtio-gpu: no se pudo dar por leído el cambio: {}", f))),
                    }
                }
                sucesos
            }
            _ => Vec::new(),
        }
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if !self.parada && self.aparato.necesita_reinicio() {
            self.parar();
            return alloc::vec![
                Suceso::Aviso(String::from("virtio-gpu: el aparato pidió reiniciarse")),
                Suceso::Recuperado { perdio_memoria: false },
            ];
        }
        Vec::new()
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        // Al reiniciarse, una virtio-vga vuelve a su modo VGA.
        let r = self.aparato.reiniciar().con("reiniciar la gráfica virtio");
        self.parar();
        r.err().into_iter().collect()
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.aparato.reiniciar() {
            Ok(()) => {
                self.parar();
                Vec::new()
            }
            Err(f) => alloc::vec![format!("FALLO al parar la gráfica virtio: {}", f)],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.parar();
        self.despertar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("virtio-gpu negociada de nuevo")] })
    }
}

impl Gpu {
    /// Lo que el anfitrión tenía se perdió: recursos y salidas.
    fn parar(&mut self) {
        self.parada = true;
        self.puntero_creado = false;
        self.recursos.values_mut().for_each(|r| r.creado = false);
        self.salidas.iter_mut().for_each(|s| *s = Salida::default());
    }
}
