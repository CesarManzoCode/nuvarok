//! La configuración del aparato, sus dos colas y el ciclo de vida.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use comun_virtio::{Cola, Trozo, negociar};
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Cambios, ControladorEntrada, InfoAparato, Reanudacion, Salida, Suceso, luz,
};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma, dma};
use controlador::{Avisos, Fallo};

use crate::codigos::*;
use crate::traductor::{Descripcion, Eje, Traductor};

const AVISO_SUCESOS: u32 = 0;
const AVISO_ESTADO: u32 = 1;
const SELECCION_NOMBRE: u8 = 0x01;
const SELECCION_IDS: u8 = 0x03;
const SELECCION_PROPIEDADES: u8 = 0x10;
const SELECCION_SUCESOS: u8 = 0x11;
const SELECCION_EJE: u8 = 0x12;
const EN_LA_UNION: usize = 8;
/// type, code y value.
const SUCESO: usize = 8;

/// Pide un dato de la configuración; devuelve cuántos bytes hay.
fn preguntar(aparato: &dyn AparatoVirtio, seleccion: u8, sub: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
    aparato.escribir_config(0, &[seleccion, sub])?;
    let mut largo = [0u8];
    aparato.leer_config(2, &mut largo)?;
    let n = usize::from(largo[0]).min(destino.len()).min(128);
    if n > 0 {
        aparato.leer_config(EN_LA_UNION, &mut destino[..n])?;
    }
    Ok(n)
}

fn mapa(aparato: &dyn AparatoVirtio, seleccion: u8, sub: u8) -> Result<[u8; 128], Fallo> {
    let mut bits = [0u8; 128];
    preguntar(aparato, seleccion, sub, &mut bits)?;
    Ok(bits)
}

fn describir_aparato(aparato: &dyn AparatoVirtio) -> Result<Descripcion, Fallo> {
    let mut nombre = [0u8; 128];
    let n = preguntar(aparato, SELECCION_NOMBRE, 0, &mut nombre)?;
    let nombre = String::from_utf8_lossy(&nombre[..n]).trim_end_matches('\0').into();
    let mut ids = [0u8; 8];
    preguntar(aparato, SELECCION_IDS, 0, &mut ids)?;
    let id = |d: usize| u16::from_le_bytes([ids[d], ids[d + 1]]);
    let mut d = Descripcion {
        nombre,
        fabricante: id(2),
        producto: id(4),
        version: id(6),
        propiedades: mapa(aparato, SELECCION_PROPIEDADES, 0)?,
        teclas: mapa(aparato, SELECCION_SUCESOS, EV_KEY as u8)?,
        relativos: mapa(aparato, SELECCION_SUCESOS, EV_REL as u8)?,
        absolutos: mapa(aparato, SELECCION_SUCESOS, EV_ABS as u8)?,
        luces: mapa(aparato, SELECCION_SUCESOS, EV_LED as u8)?,
        ejes: Vec::new(),
    };
    for codigo in 0..64u8 {
        if !bit(&d.absolutos, u16::from(codigo)) {
            continue;
        }
        // min, max, fuzz, flat y res.
        let mut b = [0u8; 20];
        preguntar(aparato, SELECCION_EJE, codigo, &mut b)?;
        let v = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        d.ejes.push(Eje { codigo: u16::from(codigo), minimo: v(0), maximo: v(4), plano: v(12), resolucion: v(16) });
    }
    Ok(d)
}

struct Colas {
    sucesos: Cola,
    /// Los buffers de sucesos, uno por ficha.
    recibidos: Coherente,
    estado: Cola,
    enviados: Coherente,
    /// Buffers de estado libres.
    libres: Vec<u32>,
}

pub struct Entradas {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    colas: Option<Colas>,
    traductor: Traductor,
    luces: u32,
    roto: bool,
    diario: Diario,
}

impl Entradas {
    pub fn abrir(aparato: Box<dyn AparatoVirtio>, avisos: Avisos, mut diario: Diario) -> Result<Entradas, Fallo> {
        let dma = aparato.dma()?;
        aparato.reiniciar()?;
        let descripcion = describir_aparato(&*aparato)?;
        diario.anotar(format!("virtio-input: {}", descripcion.nombre));
        let traductor = Traductor::nuevo(descripcion)?;
        let mut e = Entradas { aparato, dma, avisos, colas: None, traductor, luces: 0, roto: false, diario };
        e.arrancar()?;
        Ok(e)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.colas = None;
        let aparato = &*self.aparato;
        let rasgos = negociar(aparato, 0, 0)?;
        let sucesos = Cola::crear(aparato, &self.dma, 0, rasgos, 64)?;
        let estado = Cola::crear(aparato, &self.dma, 1, rasgos, 16)?;
        sucesos.activar(aparato, &self.avisos, AVISO_SUCESOS)?;
        estado.activar(aparato, &self.avisos, AVISO_ESTADO)?;
        aparato.listo()?;
        let n = sucesos.tamano();
        let mut colas = Colas {
            recibidos: self.dma.coherente(usize::from(n) * SUCESO)?,
            enviados: self.dma.coherente(usize::from(estado.tamano()) * SUCESO)?,
            libres: (0..u32::from(estado.tamano())).collect(),
            sucesos,
            estado,
        };
        for ficha in 0..u32::from(n) {
            let bus = colas.recibidos.bus_en(ficha as usize * SUCESO);
            colas.sucesos.poner(&[Trozo { bus, largo: SUCESO as u32, escribe: true }], ficha)?;
        }
        colas.sucesos.avisar_si_hace_falta(aparato);
        self.colas = Some(colas);
        self.roto = false;
        self.poner_luces()
    }

    /// Manda las luces pedidas por la cola de estado.
    fn poner_luces(&mut self) -> Result<(), Fallo> {
        let luces = self.traductor.luces();
        let Some(c) = &mut self.colas else { return Ok(()) };
        if luces == 0 {
            return Ok(());
        }
        const TABLA: [(u32, u16); 5] =
            [(luz::BLOQ_NUM, 0), (luz::BLOQ_MAYUS, 1), (luz::BLOQ_DESPL, 2), (luz::COMPOSICION, 3), (luz::KANA, 4)];
        let cambios = TABLA.iter().filter(|(l, _)| luces & l != 0).map(|&(l, codigo)| {
            (EV_LED, codigo, u32::from(self.luces & l != 0))
        });
        for (tipo, codigo, valor) in cambios.chain([(EV_SYN, 0, 0)]) {
            recoger_estado(c);
            let Some(ficha) = c.libres.pop() else {
                return Err(Fallo::nuevo(controlador::Causa::Lleno, "el aparato no toma el estado que se le manda"));
            };
            let d = ficha as usize * SUCESO;
            let mut s = [0u8; SUCESO];
            s[0..2].copy_from_slice(&tipo.to_le_bytes());
            s[2..4].copy_from_slice(&codigo.to_le_bytes());
            s[4..8].copy_from_slice(&valor.to_le_bytes());
            c.enviados.copiar_a(d, &s);
            c.estado.poner(&[Trozo { bus: c.enviados.bus_en(d), largo: SUCESO as u32, escribe: false }], ficha)?;
        }
        c.estado.avisar_si_hace_falta(&*self.aparato);
        Ok(())
    }

    fn recoger(&mut self, salida: &mut Salida) -> Result<(), Fallo> {
        let Some(c) = &mut self.colas else { return Ok(()) };
        recoger_estado(c);
        // Con tope: el anfitrión no puede tenernos aquí para siempre.
        for _ in 0..1024 {
            let Some(u) = c.sucesos.usado() else {
                if c.sucesos.pedir_avisos() {
                    continue;
                }
                break;
            };
            let ficha = u.ficha;
            let d = ficha as usize * SUCESO;
            if ficha >= u32::from(c.sucesos.tamano()) {
                continue;
            }
            dma::recoger();
            if u.largo as usize >= SUCESO {
                let mut s = [0u8; SUCESO];
                c.recibidos.copiar_de(d, &mut s);
                let tipo = u16::from_le_bytes([s[0], s[1]]);
                let codigo = u16::from_le_bytes([s[2], s[3]]);
                let valor = i32::from_le_bytes([s[4], s[5], s[6], s[7]]);
                self.traductor.suceso(tipo, codigo, valor, salida);
            }
            c.sucesos.poner(&[Trozo { bus: c.recibidos.bus_en(d), largo: SUCESO as u32, escribe: true }], ficha)?;
        }
        c.sucesos.avisar_si_hace_falta(&*self.aparato);
        if c.sucesos.rota() || self.aparato.necesita_reinicio() {
            return Err(Fallo::protocolo("el aparato de entrada virtio pide que lo reinicien"));
        }
        Ok(())
    }
}

fn recoger_estado(c: &mut Colas) {
    while let Some(u) = c.estado.usado() {
        c.libres.push(u.ficha);
    }
}

impl Drop for Entradas {
    fn drop(&mut self) {
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo detener el aparato de entrada: {}", f));
        }
        self.colas = None;
    }
}

impl Comun for Entradas {
    fn describir(&self) -> String {
        self.traductor.describir()
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.roto
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo detener el aparato de entrada: {}", f));
        }
        self.colas = None;
        alloc::vec![String::from("aparato de entrada virtio quieto")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.traductor.olvidar();
        self.arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: Vec::new() })
    }
}

impl ControladorEntrada for Entradas {
    fn aparatos(&self) -> Vec<InfoAparato> {
        alloc::vec![self.traductor.info()]
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let mut cambios = Cambios::default();
        if let Err(f) = self.aparato.confirmar(numero as u16) {
            cambios.notas.push(format!("virtio-input: {}", f));
        }
        if let Err(f) = self.recoger(salida) {
            cambios.notas.push(format!("virtio-input: {}; se reinicia", f));
            salida.push((1, Suceso::Perdidos));
            self.traductor.olvidar();
            if let Err(f) = self.arrancar() {
                cambios.notas.push(format!("virtio-input no volvió: {}", f));
                self.roto = true;
            }
        }
        cambios
    }

    fn fijar_luces(&mut self, _aparato: u16, luces: u32) -> Result<(), Fallo> {
        if self.traductor.luces() == 0 {
            return Err(Fallo::no_soportado("las luces de este aparato"));
        }
        self.luces = luces;
        self.poner_luces()
    }
}
