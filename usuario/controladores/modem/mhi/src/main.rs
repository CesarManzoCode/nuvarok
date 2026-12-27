//! Módulo de los módems de Qualcomm (SDX) por PCIe, que hablan MHI. Por sus
//! canales van MBIM o QMI, las órdenes AT y los paquetes IP (en bloques NTB o
//! desnudos/QMAP, según el firmware de cada fabricante).

#![no_std]
#![no_main]

extern crate alloc;

mod mhi;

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
use controlador::{Avisos, Causa, Con, Contexto, Fallo, Regla};
use modem::marco::Marco;
use modem::ncm;

use crate::mhi::{Mhi, Pasada, Pedido};

const AVISO_IRQ: u32 = 1;
const VECTORES: u32 = 4;

const MBIM_SALE: u8 = 12;
const QMI_SALE: u8 = 14;
const AT_SALE: u8 = 32;
const IP_SALE: u8 = 100;
/// El de entrada de cada par es el siguiente.
const ENTRA: u8 = 1;

const DATOS_MBIM: u8 = 0;
const DATOS_QMI: u8 = 1;
const CUALQUIERA: u16 = 0xffff;

const MAXIMO_CONTROL: usize = 4096;
const MAXIMO_AT: usize = 2048;
/// Lo que se recibe y se envía de datos en una transferencia.
const RECIBE: usize = 32768;
const ENVIA: usize = 16384;
const COLA_PUERTO: usize = 256;
const MIRAR_NS: i64 = 2_000_000_000;
/// Cuántas veces se arranca de nuevo un módem que se cae.
const REARRANQUES: u32 = 3;

/// (fabricante, aparato, subfabricante, subsistema, datos); gana la primera.
const APARATOS: &[(u16, u16, u16, u16, u8)] = &[
    (0x17cb, 0x011a, 0x1c5d, 0x2020, DATOS_QMI),
    (0x17cb, 0x011a, 0x1c5d, 0x202a, DATOS_QMI),
    (0x17cb, 0x011a, 0x1c5d, 0x2045, DATOS_QMI),
    (0x17cb, 0x011a, CUALQUIERA, CUALQUIERA, DATOS_QMI),
    (0x17cb, 0x0304, CUALQUIERA, CUALQUIERA, DATOS_QMI),
    (0x17cb, 0x0306, 0x17cb, 0x010c, DATOS_MBIM),
    (0x17cb, 0x0306, 0x18d7, 0x0200, DATOS_QMI),
    (0x17cb, 0x0308, 0x18d7, 0x0301, DATOS_QMI),
    (0x17cb, 0x0306, 0x1c5d, 0x2000, DATOS_QMI),
    (0x17cb, 0x0306, 0x17cb, 0x5002, DATOS_MBIM),
    (0x17cb, 0x0306, CUALQUIERA, CUALQUIERA, DATOS_QMI),
    (0x17cb, 0x0308, 0x1c5d, 0x2010, DATOS_MBIM),
    (0x17cb, 0x0308, 0x1c5d, 0x2015, DATOS_MBIM),
    (0x17cb, 0x0308, 0x105b, CUALQUIERA, DATOS_MBIM),
    (0x17cb, 0x0308, CUALQUIERA, CUALQUIERA, DATOS_QMI),
    (0x17cb, 0x0309, 0x1c5d, 0x201a, DATOS_QMI),
    (0x17cb, 0x0309, 0x1c5d, 0x2025, DATOS_QMI),
    (0x17cb, 0x0309, CUALQUIERA, CUALQUIERA, DATOS_QMI),
    (0x1eac, 0x1001, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1eac, 0x1002, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1eac, 0x1004, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1eac, 0x1007, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1eac, 0x100d, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1eac, 0x2001, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0ab, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0b0, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0b1, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0bf, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0c3, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0d8, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0d9, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0f0, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0f1, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0f2, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0f5, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe0f9, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe118, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe11d, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe11e, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x105b, 0xe123, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1269, 0x00b3, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1269, 0x00b4, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1269, 0x00ba, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x1269, 0x00bb, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x03f0, 0x0a6c, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x203e, 0x1000, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
    (0x203e, 0x1001, CUALQUIERA, CUALQUIERA, DATOS_MBIM),
];

controlador::modulo! {
    nombre: "ctl-modem-mhi",
    familia: Modem,
    reglas: &[
        Regla::pci(0x17cb, 0x011a),
        Regla::pci(0x17cb, 0x0304),
        Regla::pci(0x17cb, 0x0306),
        Regla::pci(0x17cb, 0x0308),
        Regla::pci(0x17cb, 0x0309),
        Regla::pci(0x1eac, 0x1001),
        Regla::pci(0x1eac, 0x1002),
        Regla::pci(0x1eac, 0x1004),
        Regla::pci(0x1eac, 0x1007),
        Regla::pci(0x1eac, 0x100d),
        Regla::pci(0x1eac, 0x2001),
        Regla::pci(0x105b, 0xe0ab),
        Regla::pci(0x105b, 0xe0b0),
        Regla::pci(0x105b, 0xe0b1),
        Regla::pci(0x105b, 0xe0bf),
        Regla::pci(0x105b, 0xe0c3),
        Regla::pci(0x105b, 0xe0d8),
        Regla::pci(0x105b, 0xe0d9),
        Regla::pci(0x105b, 0xe0f0),
        Regla::pci(0x105b, 0xe0f1),
        Regla::pci(0x105b, 0xe0f2),
        Regla::pci(0x105b, 0xe0f5),
        Regla::pci(0x105b, 0xe0f9),
        Regla::pci(0x105b, 0xe118),
        Regla::pci(0x105b, 0xe11d),
        Regla::pci(0x105b, 0xe11e),
        Regla::pci(0x105b, 0xe123),
        Regla::pci(0x1269, 0x00b3),
        Regla::pci(0x1269, 0x00b4),
        Regla::pci(0x1269, 0x00ba),
        Regla::pci(0x1269, 0x00bb),
        Regla::pci(0x03f0, 0x0a6c),
        Regla::pci(0x203e, 0x1000),
        Regla::pci(0x203e, 0x1001),
    ],
    firmware: &["qcom/sdx55m/sbl1.mbn", "qcom/sdx65m/xbl.elf", "qcom/sdx75m/xbl.elf"],
    iniciar: iniciar,
}

struct ModemMhi {
    mhi: Mhi,
    aparato: Aparato,
    diario: Diario,
    nombre: String,
    ids: (u16, u16),
    datos: u8,
    marco: Marco,
    activos: bool,
    puertos: [VecDeque<Vec<u8>>; 2],
    llegados: VecDeque<(u8, Vec<u8>)>,
    proximo: i64,
    rearranques: u32,
    ausente: bool,
    enviados: u64,
    recibidos: u64,
}

/// El cargador que esperan en la ROM los módems sin arranque propio; los demás
/// lo traen grabado.
fn cargador(ids: (u16, u16), sub: (u16, u16)) -> Option<&'static str> {
    match (ids, sub) {
        ((0x17cb, 0x0306), (0x17cb, 0x010c | 0x5002) | (0x18d7, 0x0200)) => None,
        ((0x17cb, 0x0306), _) => Some("qcom/sdx55m/sbl1.mbn"),
        ((0x17cb, 0x0308), (0x18d7, 0x0301) | (0x1c5d, 0x2010 | 0x2015) | (0x105b, _)) => None,
        ((0x17cb, 0x0308), _) => Some("qcom/sdx65m/xbl.elf"),
        ((0x17cb, 0x0309), (0x1c5d, 0x201a | 0x2025)) => None,
        ((0x17cb, 0x0309), _) => Some("qcom/sdx75m/xbl.elf"),
        _ => None,
    }
}

fn pedidos(control: u8) -> Vec<Pedido> {
    let par = |numero, elementos, sale, entra, eventos, hardware| {
        [
            Pedido { numero, entrada: false, elementos, bytes: sale, eventos, hardware },
            Pedido { numero: numero + ENTRA, entrada: true, elementos, bytes: entra, eventos: eventos + usize::from(hardware), hardware },
        ]
    };
    let mut p = Vec::new();
    p.extend(par(control, 8, MAXIMO_CONTROL, RECIBE, 0, false));
    p.extend(par(AT_SALE, 16, MAXIMO_AT, MAXIMO_AT, 0, false));
    // Los de datos tienen cada uno su anillo de eventos: 1 el que sale, 2 el que entra.
    p.extend(par(IP_SALE, 32, ENVIA, RECIBE, 1, true));
    p
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorModem>, Fallo> {
    let Contexto { nombre, aparato, avisos, mut diario, firmware, .. } = contexto;
    let aparato = aparato.pci()?;
    let leer = |d| aparato.config_leer(d, 4).con("leer la configuración PCI");
    let id = leer(0)? as u32;
    let sub = leer(0x2c)? as u32;
    let ids = (id as u16, (id >> 16) as u16);
    let sub = (sub as u16, (sub >> 16) as u16);
    let datos = APARATOS
        .iter()
        .find(|a| {
            (a.0, a.1) == ids && (a.2 == CUALQUIERA || a.2 == sub.0) && (a.3 == CUALQUIERA || a.3 == sub.1)
        })
        .map(|a| a.4)
        .ok_or_else(|| Fallo::no_soportado("este subsistema de módem MHI"))?;
    aparato.bus_maestro(true).con("encender el bus maestro")?;
    let mut mhi = Mhi::nuevo(&aparato, &avisos, AVISO_IRQ)?;
    let (modo, cuantas) = mhi.interrupciones();
    diario.anotar(format!("{} interrupciones por {}", cuantas, modo));
    let control = if datos == DATOS_MBIM { MBIM_SALE } else { QMI_SALE };
    if let Some(nombre) = cargador(ids, sub) {
        mhi.con_cargador(firmware, nombre);
    }
    mhi.arrancar(&pedidos(control))?;
    diario.anotar(format!("MHI {:#x} en marcha, control por {}", mhi.version, if datos == DATOS_MBIM { "MBIM" } else { "QMI" }));
    let marco = if datos == DATOS_MBIM {
        let parametros = ncm::Parametros { max_entrada: RECIBE as u32, ..ncm::Parametros::default() };
        Marco::Ntb { parametros, corto: true, secuencia: 0 }
    } else {
        Marco::Qmi { version: 0 }
    };
    Ok(Box::new(ModemMhi {
        mhi,
        aparato,
        diario,
        nombre,
        ids,
        datos,
        marco,
        activos: false,
        puertos: [VecDeque::new(), VecDeque::new()],
        llegados: VecDeque::new(),
        proximo: monotonico().saturating_add(MIRAR_NS),
        rearranques: 0,
        ausente: false,
        enviados: 0,
        recibidos: 0,
    }))
}

impl ModemMhi {
    fn control(&self) -> u8 {
        if self.datos == DATOS_MBIM { MBIM_SALE } else { QMI_SALE }
    }

    fn canal_de(&self, puerto: usize) -> u8 {
        if puerto == 0 { self.control() } else { AT_SALE }
    }

    fn rearrancar(&mut self) -> Result<(), Fallo> {
        for p in &mut self.puertos {
            p.clear();
        }
        self.llegados.clear();
        let control = self.control();
        self.mhi.parar()?;
        self.mhi.arrancar(&pedidos(control))
    }

    fn mirar(&mut self) -> Novedades {
        let mut pasada = Pasada::default();
        self.mhi.pasada(&mut pasada);
        let mut n = Novedades { puede_enviar: pasada.hay_lugar, ..Novedades::default() };
        let control = self.control();
        for (canal, d) in pasada.llegado {
            if canal == IP_SALE + ENTRA {
                if self.activos {
                    self.llegados.extend(self.marco.separar(&d));
                    n.datos = !self.llegados.is_empty();
                }
                continue;
            }
            let puerto = usize::from(canal != control + ENTRA);
            if let Some(cola) = self.puertos.get_mut(puerto)
                && !d.is_empty()
            {
                if cola.len() >= COLA_PUERTO {
                    cola.pop_front();
                }
                cola.push_back(d);
                n.control = true;
            }
        }
        if self.mhi.ausente() {
            self.ausente = true;
        } else if pasada.caido && self.rearranques < REARRANQUES {
            self.rearranques += 1;
            match self.rearrancar() {
                Ok(()) => {
                    self.diario.avisar("el módem se cayó y se volvió a arrancar");
                    n.reiniciado = true;
                }
                Err(f) => {
                    self.diario.avisar(format!("el módem se cayó y no volvió: {}", f));
                    self.ausente = true;
                }
            }
        } else if pasada.caido {
            self.ausente = true;
        }
        n
    }
}

impl Comun for ModemMhi {
    fn describir(&self) -> String {
        format!(
            "módem MHI {:04x}:{:04x}, versión {:#x}, estado {}, datos en {}; {} paquetes enviados, {} recibidos, {} errores",
            self.ids.0,
            self.ids.1,
            self.mhi.version,
            self.mhi.estado_actual(),
            self.marco.nombre(),
            self.enviados,
            self.recibidos,
            self.mhi.errores,
        )
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        match self.mhi.dormir() {
            Ok(()) => notas.push(String::from("MHI en M3")),
            Err(f) => {
                notas.push(format!("no entró en M3 ({}), se reinicia", f.texto));
                if let Err(f) = self.mhi.parar() {
                    notas.push(f.texto);
                }
            }
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("no se pudo apagar el bus maestro: {}", e.nombre()));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).con("encender el bus maestro")?;
        if matches!(self.mhi.despertar(), Ok(true)) {
            return Ok(Reanudacion { retomado: false, perdidas: 0, notas: vec![String::from("MHI de vuelta en M0")] });
        }
        self.rearrancar()?;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas: vec![String::from("el módem perdió su estado y se arrancó de nuevo")] })
    }
}

impl Drop for ModemMhi {
    fn drop(&mut self) {
        // Antes de soltar la memoria, que el aparato deje de usarla.
        let _ = self.mhi.parar();
        let _ = self.aparato.bus_maestro(false);
    }
}

impl ControladorModem for ModemMhi {
    fn modelo(&self) -> String {
        format!("Qualcomm SDX por PCIe ({:04x}:{:04x})", self.ids.0, self.ids.1)
    }

    fn ubicacion(&self) -> String {
        self.nombre.clone()
    }

    fn identificador(&self) -> (u16, u16) {
        self.ids
    }

    fn puertos(&self) -> Vec<PuertoControl> {
        let habla = if self.datos == DATOS_MBIM { Habla::Mbim } else { Habla::Qmi };
        vec![
            PuertoControl { habla, nombre: format!("mhi canal {}", self.control()), maximo: MAXIMO_CONTROL },
            PuertoControl { habla: Habla::At, nombre: format!("mhi canal {}", AT_SALE), maximo: MAXIMO_AT },
        ]
    }

    fn escribir(&mut self, puerto: usize, datos: &[u8]) -> Result<(), Fallo> {
        if puerto > 1 {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay ese puerto"));
        }
        if self.mhi.escribir(self.canal_de(puerto), datos)? {
            Ok(())
        } else {
            Err(Fallo::nuevo(Causa::Lleno, "el canal del módem está lleno"))
        }
    }

    fn leer(&mut self, puerto: usize) -> Result<Option<Vec<u8>>, Fallo> {
        if self.ausente {
            return Err(Fallo::ausente("leer del módem"));
        }
        Ok(self.puertos.get_mut(puerto).and_then(VecDeque::pop_front))
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let Some(vector) = numero.checked_sub(AVISO_IRQ).filter(|&v| v < VECTORES) else {
            return Novedades::default();
        };
        if let Err(f) = self.mhi.confirmar(vector) {
            self.diario.anotar(format!("no se pudo confirmar la interrupción: {}", f.texto));
        }
        self.mirar()
    }

    fn proximo_plazo(&self) -> i64 {
        self.proximo
    }

    fn vencer(&mut self) -> Novedades {
        self.proximo = monotonico().saturating_add(MIRAR_NS);
        if self.ausente {
            return Novedades::default();
        }
        self.mirar()
    }

    fn datos(&self) -> Option<OfertaDatos> {
        // Extremo PCIe (3) e interfaz 4, los de los módems MHI.
        Some(OfertaDatos {
            qmap: u8::from(self.datos == DATOS_QMI),
            max_descarga: RECIBE as u32,
            max_datagramas: 32,
            enlace: 3,
            interfaz: 4,
            sesiones: 8,
            mtu: 1500,
        })
    }

    fn activar_datos(&mut self, qmap: u8, _max_descarga: u32) -> Result<(), Fallo> {
        if let Marco::Qmi { version } = &mut self.marco {
            *version = qmap;
        }
        self.activos = true;
        Ok(())
    }

    fn desactivar_datos(&mut self) {
        self.activos = false;
        self.llegados.clear();
    }

    fn enviar_ip(&mut self, sesion: u8, paquetes: &[&[u8]]) -> Result<usize, Fallo> {
        if !self.activos || paquetes.is_empty() || !self.mhi.hay_lugar(IP_SALE) {
            return Ok(0);
        }
        let b = self.marco.armar(sesion, paquetes, ENVIA);
        if b.paquetes == 0 {
            self.diario.anotar(format!("paquete de {} bytes descartado: no cabe", paquetes[0].len()));
            return Ok(1);
        }
        if !self.mhi.escribir(IP_SALE, &b.datos)? {
            return Ok(0);
        }
        self.enviados = self.enviados.saturating_add(b.paquetes as u64);
        Ok(b.paquetes)
    }

    fn recibir_ip(&mut self) -> Vec<(u8, Vec<u8>)> {
        self.recibidos = self.recibidos.saturating_add(self.llegados.len() as u64);
        self.llegados.drain(..).collect()
    }

    fn reiniciar_aparato(&mut self) -> Result<(), Fallo> {
        self.mhi.reiniciar_chip();
        controlador::espera::pausa_ms(2000);
        self.rearranques = 0;
        self.rearrancar()
    }
}
