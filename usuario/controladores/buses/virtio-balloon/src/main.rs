//! El globo virtio (virtio 1.3, 5.5): el anfitrión pide memoria del huésped
//! cambiando `num_pages` y este le presta páginas o las recupera. Informa al
//! anfitrión de la memoria libre y total.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use comun_globo::{Bloque, Globo, PAGINAS_POR_BLOQUE};
use comun_virtio::{Cola, Trozo, config32, negociar};
use controlador::avisos::Avisos;
use controlador::buses::virtio::AparatoVirtio;
use controlador::familias::buses::{Buses, CambioBus, ControladorBuses, Ofrecido};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Coherente, Dma};
use controlador::{Contexto, Fallo, Regla, espera};
use nv::interfaz::Paquete;

const VIRTIO_GLOBO: u32 = 5;

controlador::modulo! {
    nombre: "ctl-buses-virtio-balloon",
    familia: Buses,
    reglas: &[Regla::virtio(VIRTIO_GLOBO)],
    firmware: &[],
    iniciar: iniciar,
}

const F_AVISAR_ANTES: u64 = 1 << 0;
const F_ESTADISTICAS: u64 = 1 << 1;
const CFG_PEDIDAS: usize = 0;
const CFG_PRESTADAS: usize = 4;
/// Marcas de las estadísticas: memoria libre, total y disponible.
const S_LIBRE: u16 = 4;
const S_TOTAL: u16 = 5;
const S_DISPONIBLE: u16 = 6;
const PLAZO_US: u64 = 1_000_000;
const AVISO_CONFIG: u32 = 1;
const AVISO_INFLAR: u32 = 2;
const AVISO_DESINFLAR: u32 = 3;
const AVISO_ESTADISTICAS: u32 = 4;

struct Marcha {
    rasgos: u64,
    inflar: Cola,
    desinflar: Cola,
    estadisticas: Option<Cola>,
    /// Los números de página que se mandan.
    lista: Coherente,
    cifras: Coherente,
}

struct Modulo {
    aparato: Box<dyn AparatoVirtio>,
    dma: Dma,
    avisos: Avisos,
    globo: Globo,
    marcha: Option<Marcha>,
    ausente: bool,
    sin_memoria: bool,
    diario: Diario,
}

/// Manda los números de página de un bloque y espera la confirmación.
fn contar(cola: &mut Cola, lista: &Coherente, aparato: &dyn AparatoVirtio, bloque: &Bloque) -> Result<(), Fallo> {
    let mut largo = 0;
    for (i, marco) in bloque.marcos().take(PAGINAS_POR_BLOQUE).enumerate() {
        let marco = u32::try_from(marco).map_err(|_| Fallo::protocolo("una página más arriba de lo que cuenta el globo virtio"))?;
        lista.copiar_a(i * 4, &marco.to_le_bytes());
        largo += 4;
    }
    cola.poner(&[Trozo { bus: lista.bus(), largo, escribe: false }], 0)?;
    cola.avisar_si_hace_falta(aparato);
    espera::exigir("que el anfitrión tome las páginas del globo", PLAZO_US, || cola.usado().is_some())
}

fn poner_cifras(cola: &mut Cola, cifras: &Coherente, aparato: &dyn AparatoVirtio) -> Result<(), Fallo> {
    let (total, libre) = nv::anfitrion::memoria().unwrap_or((0, 0));
    for (i, (marca, valor)) in [(S_LIBRE, libre), (S_TOTAL, total), (S_DISPONIBLE, libre)].into_iter().enumerate() {
        cifras.copiar_a(i * 10, &marca.to_le_bytes());
        cifras.copiar_a(i * 10 + 2, &valor.to_le_bytes());
    }
    cola.poner(&[Trozo { bus: cifras.bus(), largo: 30, escribe: false }], 0)?;
    cola.avisar_si_hace_falta(aparato);
    Ok(())
}

impl Modulo {
    fn arrancar(&mut self) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let rasgos = negociar(aparato, F_AVISAR_ANTES | F_ESTADISTICAS, 0)?;
        // La negociación reinició el aparato: el anfitrión olvidó el globo.
        self.marcha = None;
        self.globo.vaciar();
        let mut inflar = Cola::crear(aparato, &self.dma, 0, rasgos, 16)?;
        inflar.activar(aparato, &self.avisos, AVISO_INFLAR)?;
        inflar.callar();
        let mut desinflar = Cola::crear(aparato, &self.dma, 1, rasgos, 16)?;
        desinflar.activar(aparato, &self.avisos, AVISO_DESINFLAR)?;
        desinflar.callar();
        let estadisticas = if rasgos & F_ESTADISTICAS != 0 {
            let cola = Cola::crear(aparato, &self.dma, 2, rasgos, 4)?;
            cola.activar(aparato, &self.avisos, AVISO_ESTADISTICAS)?;
            Some(cola)
        } else {
            None
        };
        aparato.avisar_config(&self.avisos, AVISO_CONFIG)?;
        aparato.listo()?;
        let lista = self.dma.coherente(PAGINAS_POR_BLOQUE * 4)?;
        let cifras = self.dma.coherente(64)?;
        let mut marcha = Marcha { rasgos, inflar, desinflar, estadisticas, lista, cifras };
        if let Some(cola) = &mut marcha.estadisticas {
            poner_cifras(cola, &marcha.cifras, aparato)?;
        }
        self.marcha = Some(marcha);
        self.avisos.avisar(AVISO_CONFIG, [0; 4])
    }

    /// Un paso hacia lo que pide el anfitrión; si falta, se avisa a sí mismo.
    fn ajustar(&mut self) -> Result<(), Fallo> {
        let aparato = &*self.aparato;
        let Some(m) = &mut self.marcha else { return Ok(()) };
        let pedidas = config32(aparato, CFG_PEDIDAS)? as usize;
        let prestadas = self.globo.paginas();
        if pedidas > prestadas {
            match self.globo.reservar(pedidas - prestadas) {
                Some(bloque) => {
                    contar(&mut m.inflar, &m.lista, aparato, &bloque)?;
                    self.globo.guardar(bloque);
                    self.sin_memoria = false;
                }
                None => {
                    if !self.sin_memoria {
                        self.sin_memoria = true;
                        self.diario.anotar(format!("el anfitrión pide {} páginas y solo se pueden prestar {}", pedidas, prestadas));
                    }
                }
            }
        } else if pedidas < prestadas
            && let Some(bloque) = self.globo.sacar()
        {
            // El anfitrión tiene que saberlo antes de que se usen (con o sin
            // `MUST_TELL_HOST`); si no contesta, el bloque sigue prestado.
            if let Err(f) = contar(&mut m.desinflar, &m.lista, aparato, &bloque) {
                self.globo.guardar(bloque);
                return Err(f);
            }
        }
        let ahora = u32::try_from(self.globo.paginas()).unwrap_or(u32::MAX);
        aparato.escribir_config(CFG_PRESTADAS, &ahora.to_le_bytes())?;
        if self.globo.paginas() != pedidas && !self.sin_memoria {
            self.avisos.avisar(AVISO_CONFIG, [0; 4])?;
        }
        Ok(())
    }
}

impl Drop for Modulo {
    fn drop(&mut self) {
        // Primero se reinicia: el anfitrión olvida el globo y deja las colas.
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo reiniciar el globo: {}", f));
        }
        self.marcha = None;
        self.globo.vaciar();
    }
}

impl Comun for Modulo {
    fn describir(&self) -> String {
        format!(
            "globo virtio: {} páginas prestadas ({} MiB), características {:#x}",
            self.globo.paginas(),
            self.globo.paginas() / 256,
            self.marcha.as_ref().map_or(0, |m| m.rasgos)
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Err(f) = self.aparato.reiniciar() {
            self.diario.avisar(format!("no se pudo detener el globo: {}", f));
        }
        self.marcha = None;
        self.globo.vaciar();
        alloc::vec![String::from("globo virtio vaciado y quieto")]
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.arrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: alloc::vec![String::from("globo virtio armado de nuevo")] })
    }
}

impl ControladorBuses for Modulo {
    fn ofrecer(&mut self) -> Vec<(String, Ofrecido)> {
        Vec::new()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Vec<CambioBus> {
        let Some(m) = &mut self.marcha else { return Vec::new() };
        if let Some(cola) = &mut m.estadisticas
            && cola.usado().is_some()
        {
            if let Err(f) = poner_cifras(cola, &m.cifras, &*self.aparato) {
                self.diario.avisar(format!("no se pudieron mandar las cifras de memoria: {}", f));
            }
            cola.pedir_avisos();
        }
        let confirmar = match numero {
            AVISO_DESINFLAR => 1,
            AVISO_ESTADISTICAS => 2,
            _ => 0,
        };
        if let Err(f) = self.aparato.confirmar(confirmar) {
            self.diario.avisar(format!("no se pudo confirmar la interrupción: {}", f));
        }
        if let Err(f) = self.ajustar() {
            self.diario.avisar(format!("el globo no pudo ajustarse: {}", f));
            self.ausente = self.aparato.necesita_reinicio();
        }
        Vec::new()
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorBuses>, Fallo> {
    let Contexto { aparato, avisos, diario, .. } = contexto;
    let aparato = aparato.virtio()?;
    let dma = aparato.dma()?;
    // Los números de página son de 32 bits: hasta 44 bits de dirección.
    let globo = Globo::nuevo(44)?;
    let mut modulo = Modulo { aparato, dma, avisos, globo, marcha: None, ausente: false, sin_memoria: false, diario };
    modulo.arrancar()?;
    Ok(Box::new(modulo))
}
