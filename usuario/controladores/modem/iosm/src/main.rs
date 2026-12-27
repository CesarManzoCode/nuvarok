//! Módulo de los módems Intel XMM7360 y XMM7560 por PCIe. El 7560 se maneja por
//! MBIM; el 7360 solo ofrece aquí órdenes AT (su control de datos es XMMRPC).

#![no_std]
#![no_main]

extern crate alloc;

mod ipc;
mod mux;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::monotonico;
use controlador::familias::Comun;
use controlador::familias::modem::{ControladorModem, Habla, Modem, Novedades, OfertaDatos, PuertoControl, Reanudacion};
use controlador::modulo::Diario;
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Causa, Con, Contexto, Fallo, Regla};

use crate::ipc::{ETAPA_CAIDA, Ipc, Tubo};
use crate::mux::Mux;

const AVISO_IRQ: u32 = 1;
const INTEL: u16 = 0x8086;
const XMM7560: u16 = 0x7560;
const XMM7360: u16 = 0x7360;

const AT_BUFER: usize = 2048;
const MBIM_BUFER: usize = 32 * 1024;
const COLA_PUERTO: usize = 256;
const MIRAR_NS: i64 = 500_000_000;
/// Con bloques agrupados o ligeros: (descriptores de subida, de bajada, búfer).
const DATOS_AGRUPADOS: (usize, usize, usize) = (60, 60, 16 * 1024);
const DATOS_LIGEROS: (usize, usize, usize) = (128, 256, 2048);

controlador::modulo! {
    nombre: "ctl-modem-iosm",
    familia: Modem,
    reglas: &[Regla::pci(INTEL, XMM7560), Regla::pci(INTEL, XMM7360)],
    firmware: &[],
    iniciar: iniciar,
}

struct Puerto {
    habla: Habla,
    sale: Tubo,
    entra: Tubo,
    llegado: VecDeque<Vec<u8>>,
}

struct Datos {
    sale: Tubo,
    entra: Tubo,
    mux: Mux,
    abierto: bool,
}

struct ModemIosm {
    ipc: Ipc,
    puertos: Vec<Puerto>,
    /// Solo en el 7560.
    datos: Option<Datos>,
    vectores: Vectores,
    aparato: Aparato,
    diario: Diario,
    nombre: String,
    id: u16,
    llegados: VecDeque<(u8, Vec<u8>)>,
    proximo: i64,
    caido: bool,
    enviados: u64,
    recibidos: u64,
}

fn abrir_puertos(ipc: &mut Ipc, puertos: &mut [Puerto]) -> Result<(), Fallo> {
    for p in puertos {
        p.llegado.clear();
        ipc.abrir(&mut p.sale, 0)?;
        ipc.abrir(&mut p.entra, 0)?;
    }
    Ok(())
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorModem>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, .. } = contexto;
    let aparato = aparato.pci()?;
    let id = (aparato.config_leer(0, 4).con("leer la configuración PCI")? >> 16) as u16;
    aparato.bus_maestro(true).con("encender el bus maestro")?;
    let timbres = Registros::bar(&aparato, 0, 0x60)?;
    let mmio = Registros::bar(&aparato, 2, 0xf8)?;
    let vectores = Vectores::pedir(&aparato, &avisos, AVISO_IRQ, 1, 1)?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let mut ipc = Ipc::nuevo(&dma, timbres, mmio)?;
    ipc.arrancar()?;

    let puerto = |habla, sale, entra, entradas, medida| -> Result<Puerto, Fallo> {
        Ok(Puerto {
            habla,
            sale: Tubo::nuevo(&dma, sale, entradas, medida, false)?,
            entra: Tubo::nuevo(&dma, entra, entradas, medida, true)?,
            llegado: VecDeque::new(),
        })
    };
    let mut puertos = Vec::new();
    if id == XMM7560 {
        puertos.push(puerto(Habla::Mbim, 12, 13, 4, MBIM_BUFER)?);
    }
    puertos.push(puerto(Habla::At, 4, 5, 4, AT_BUFER)?);
    abrir_puertos(&mut ipc, &mut puertos)?;
    let datos = if id == XMM7560 {
        let (agrupa, por_creditos) = ipc.capacidades();
        let (s, e, medida) = if agrupa { DATOS_AGRUPADOS } else { DATOS_LIGEROS };
        Some(Datos {
            sale: Tubo::nuevo(&dma, 0, s, medida, false)?,
            entra: Tubo::nuevo(&dma, 1, e, medida, true)?,
            mux: Mux::nuevo(agrupa, por_creditos),
            abierto: false,
        })
    } else {
        None
    };
    diario.anotar(format!("IPC en marcha, versión {:#x}, interrupciones por {}", ipc.version(), vectores.nombre()));
    Ok(Box::new(ModemIosm {
        ipc,
        puertos,
        datos,
        vectores,
        aparato,
        diario,
        nombre,
        id,
        llegados: VecDeque::new(),
        proximo: monotonico().saturating_add(MIRAR_NS),
        caido: false,
        enviados: 0,
        recibidos: 0,
    }))
}

impl ModemIosm {
    fn mirar(&mut self) -> Novedades {
        let mut n = Novedades::default();
        if self.caido {
            return n;
        }
        if self.ipc.ausente() {
            self.caido = true;
            return n;
        }
        if self.ipc.etapa() == ETAPA_CAIDA {
            self.diario.avisar("el sistema del módem se cayó: hay que apagar y encender el equipo");
            self.caido = true;
            return n;
        }
        self.ipc.atender_sueno();
        for p in &mut self.puertos {
            let cola = &mut p.llegado;
            self.ipc.recibir(&mut p.entra, |d| {
                if cola.len() >= COLA_PUERTO {
                    cola.pop_front();
                }
                cola.push_back(d);
                n.control = true;
            });
        }
        if let Some(d) = &mut self.datos
            && d.abierto
        {
            let mut paquetes = Vec::new();
            let mux = &mut d.mux;
            self.ipc.recibir(&mut d.entra, |b| mux.leer(&b, &mut paquetes));
            self.llegados.extend(paquetes);
            n.datos = !self.llegados.is_empty();
            n.puede_enviar = true;
            while let Some(orden) = d.mux.salida.front() {
                match self.ipc.enviar(&mut d.sale, orden) {
                    Ok(false) => break,
                    r => {
                        if let Err(f) = r {
                            self.diario.anotar(f.texto);
                        }
                        d.mux.salida.pop_front();
                    }
                }
            }
        }
        n
    }

    fn vaciar_ordenes(&mut self) -> Result<(), Fallo> {
        if let Some(d) = &mut self.datos {
            while let Some(orden) = d.mux.salida.front() {
                if !self.ipc.enviar(&mut d.sale, orden)? {
                    break;
                }
                d.mux.salida.pop_front();
            }
        }
        Ok(())
    }

    /// Arranca de nuevo el IPC y vuelve a abrir los tubos de control.
    fn rearrancar(&mut self) -> Result<(), Fallo> {
        self.llegados.clear();
        if let Some(d) = &mut self.datos {
            d.abierto = false;
            d.mux.cerrar();
        }
        self.ipc.arrancar()?;
        abrir_puertos(&mut self.ipc, &mut self.puertos)
    }
}

impl Comun for ModemIosm {
    fn describir(&self) -> String {
        format!(
            "módem Intel XMM{:04x}, etapa {:#010x}{}; {} paquetes enviados, {} recibidos",
            self.id,
            self.ipc.etapa(),
            if self.caido { ", caído" } else { "" },
            self.enviados,
            self.recibidos,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.caido
    }

    fn suspender(&mut self) -> Vec<String> {
        match self.ipc.dormir(true) {
            Ok(()) => vec![String::from("el módem quedó avisado de que el equipo duerme")],
            Err(f) => vec![f.texto],
        }
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        if self.ipc.dormir(false).is_ok() {
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("el módem despertó")] });
        }
        self.rearrancar()?;
        self.caido = false;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("el módem perdió su estado y se arrancó de nuevo")] })
    }
}

impl Drop for ModemIosm {
    fn drop(&mut self) {
        // Antes de soltar la memoria, que el aparato deje de usarla.
        if let Some(d) = &self.datos
            && d.abierto
        {
            let _ = self.ipc.cerrar(&d.entra);
            let _ = self.ipc.cerrar(&d.sale);
        }
        for p in &self.puertos {
            let _ = self.ipc.cerrar(&p.entra);
            let _ = self.ipc.cerrar(&p.sale);
        }
        let _ = self.ipc.apagar();
        let _ = self.aparato.bus_maestro(false);
    }
}

impl ControladorModem for ModemIosm {
    fn modelo(&self) -> String {
        format!("Intel XMM{:04x} por PCIe", self.id)
    }

    fn ubicacion(&self) -> String {
        self.nombre.clone()
    }

    fn identificador(&self) -> (u16, u16) {
        (INTEL, self.id)
    }

    fn puertos(&self) -> Vec<PuertoControl> {
        self.puertos
            .iter()
            .map(|p| PuertoControl {
                habla: p.habla,
                nombre: format!("tubos {} y {}", p.sale.numero, p.entra.numero),
                maximo: p.sale.medida(),
            })
            .collect()
    }

    fn escribir(&mut self, puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
        let p = self.puertos.get_mut(puerto).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay ese puerto"))?;
        if self.ipc.enviar(&mut p.sale, datos)? {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Lleno, "el tubo del módem está lleno"))
        }
    }

    fn leer(&mut self, puerto: usize) -> Result<Option<Vec<u8>>, Fallo> {
        if self.caido {
            return Err(Fallo::ausente("leer del módem"));
        }
        Ok(self.puertos.get_mut(puerto).and_then(|p| p.llegado.pop_front()))
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        if numero != AVISO_IRQ {
            return Novedades::default();
        }
        if let Err(f) = self.vectores.confirmar(0) {
            self.diario.anotar(format!("no se pudo confirmar la interrupción: {}", f.texto));
        }
        self.mirar()
    }

    fn proximo_plazo(&self) -> i64 {
        self.proximo
    }

    fn vencer(&mut self) -> Novedades {
        self.proximo = monotonico().saturating_add(MIRAR_NS);
        self.mirar()
    }

    fn datos(&self) -> Option<OfertaDatos> {
        self.datos.as_ref().map(|_| OfertaDatos {
            qmap: 0,
            max_descarga: DATOS_AGRUPADOS.2 as u32,
            max_datagramas: 32,
            enlace: 3,
            interfaz: 0,
            sesiones: mux::SESIONES as u8,
            mtu: 1500,
        })
    }

    fn activar_datos(&mut self, _qmap: u8, _max_descarga: u32) -> Result<(), Fallo> {
        let Some(d) = &mut self.datos else { return Err(Fallo::no_soportado("datos en el XMM7360 (requieren XMMRPC)")) };
        if !d.abierto {
            self.ipc.abrir(&mut d.sale, 0)?;
            self.ipc.abrir(&mut d.entra, 1000)?;
            d.abierto = true;
        }
        d.mux.abierta(0);
        self.vaciar_ordenes()
    }

    fn desactivar_datos(&mut self) {
        self.llegados.clear();
        if let Some(d) = &mut self.datos
            && d.abierto
        {
            d.abierto = false;
            d.mux.cerrar();
            for t in [&d.entra, &d.sale] {
                if let Err(f) = self.ipc.cerrar(t) {
                    self.diario.anotar(f.texto);
                }
            }
        }
    }

    fn enviar_ip(&mut self, sesion: u8, paquetes: &[&[u8]]) -> Result<usize, Fallo> {
        let mut hechos = 0;
        if let Some(d) = &mut self.datos
            && d.abierto
        {
            d.mux.abierta(sesion);
            while let Some(resto) = paquetes.get(hechos..).filter(|r| !r.is_empty()) {
                if resto.first().is_some_and(|p| p.is_empty() || p.len() > 1500) {
                    self.diario.anotar(String::from("paquete de tamaño imposible descartado"));
                    hechos += 1;
                    continue;
                }
                let (bloque, n) = d.mux.armar(sesion, resto, d.sale.medida());
                if n == 0 || !self.ipc.enviar(&mut d.sale, &bloque)? {
                    break;
                }
                hechos += n;
            }
        }
        self.enviados = self.enviados.saturating_add(hechos as u64);
        self.vaciar_ordenes()?;
        Ok(hechos)
    }

    fn recibir_ip(&mut self) -> Vec<(u8, Vec<u8>)> {
        self.recibidos = self.recibidos.saturating_add(self.llegados.len() as u64);
        self.llegados.drain(..).collect()
    }
}
