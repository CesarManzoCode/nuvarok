//! La cámara que se ve: sus modos, sus búferes y los cuadros que van llegando.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::familias::camara::{
    Abierto, Bufer, ControladorCamara, Formato, InfoCamara, Intervalos, Modo, Pedido, Posicion, PuertaIsp, Suceso,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

use crate::isp::{self, Isp, Mapeado};

const TAMANOS: [(u32, u32); 10] = [
    (640, 360), (640, 480), (1280, 720), (1280, 960), (1920, 1080), (1920, 1440), (2560, 1440), (2880, 1620),
    (2880, 1624), (2888, 1808),
];
/// 30 cuadros por segundo, en unidades de 100 ns.
const INTERVALO: u32 = 333_333;
/// El firmware no empieza con menos búferes.
const MINIMO_BUFERES: usize = 4;
// Formatos de salida del firmware.
const NV12: u32 = 1;
const YUV422: u32 = 7;
// Estados de un búfer en sus metadatos.
const SALTADO: u32 = 1;
const LLENO: u32 = 3;
const SUCIO: u32 = 5;
/// Cada cuánto se miran los anillos mientras hay flujo.
const MIRAR_NS: i64 = 5_000_000;
/// Sin un cuadro en este tiempo, el flujo se da por muerto.
const SIN_CUADROS_NS: i64 = 3_000_000_000;

struct Flujo {
    abierto: Abierto,
    /// Los del servicio primero; los que faltaban para el mínimo, detrás.
    imagenes: Vec<Mapeado>,
    del_servicio: usize,
    /// Los que tiene el ISP, en el orden en que los llena.
    cola: VecDeque<usize>,
    secuencia: u32,
    ultimo_ns: i64,
}

pub struct CamaraIsp {
    isp: Isp,
    diario: Diario,
    preparado: Option<Abierto>,
    flujo: Option<Flujo>,
}

fn entregar(isp: &mut Isp, abierto: &Abierto, gpu: u64) -> Result<(), Fallo> {
    let planos = if abierto.formato == Formato::Nv12 {
        let brillo = abierto.ancho * abierto.alto;
        [(gpu, brillo), (gpu + u64::from(brillo), brillo / 2)]
    } else {
        [(gpu, abierto.largo as u32), (0, 0)]
    };
    isp.dar_bufer(isp::DE_IMAGEN, planos)
}

impl CamaraIsp {
    pub fn nueva(diario: Diario) -> CamaraIsp {
        CamaraIsp { isp: Isp::nuevo(), diario, preparado: None, flujo: None }
    }

    fn empezar(&mut self, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        let abierto = self.preparado.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no se eligió un modo"))?;
        if buferes.iter().any(|b| b.largo() < abierto.largo) {
            return Err(Fallo::nuevo(Causa::Argumento, "los búferes son chicos para el modo"));
        }
        self.isp.encender()?;
        let del_servicio = buferes.len();
        self.flujo = Some(Flujo {
            abierto,
            imagenes: Vec::new(),
            del_servicio,
            cola: VecDeque::new(),
            secuencia: 0,
            ultimo_ns: monotonico(),
        });
        let mut buferes = buferes;
        while buferes.len() < MINIMO_BUFERES {
            buferes.push(Bufer::nuevo(abierto.largo)?);
        }
        for b in buferes {
            let mapeado = self.isp.mapear(b)?;
            if let Some(f) = &mut self.flujo {
                f.imagenes.push(mapeado);
            }
        }
        let (formato, linea, color) = if abierto.formato == Formato::Nv12 {
            (NV12, abierto.ancho, abierto.ancho)
        } else {
            (YUV422, abierto.ancho * 2, 0)
        };
        self.isp.dar_reserva()?;
        // MIPI0 con su sensor, la tubería de ese puerto y reducción de ruido
        // entre cuadros.
        self.isp.orden(isp::CONFIGURAR, &[1, 0, 0x5f91, 1, 0])?;
        // Canal de vista previa; rango completo.
        self.isp.orden(isp::FIJAR_SALIDA, &[0, formato, abierto.ancho, abierto.alto, linea, color, 0])?;
        self.isp.orden(isp::HABILITAR_SALIDA, &[0, 1])?;
        self.isp.dar_metadatos()?;
        if let Some(f) = &mut self.flujo {
            for (n, i) in f.imagenes.iter().enumerate() {
                entregar(&mut self.isp, &abierto, i.gpu)?;
                f.cola.push_back(n);
            }
            f.ultimo_ns = monotonico();
        }
        self.isp.orden(isp::EMPEZAR, &[])?;
        Ok(())
    }

    /// Para el flujo y apaga el ISP. Dice lo que no salió bien.
    fn cerrar(&mut self) -> Vec<String> {
        let mut fallos = Vec::new();
        let Some(f) = self.flujo.take() else { return fallos };
        if self.isp.encendido() {
            for (clase, datos) in [(isp::HABILITAR_SALIDA, &[0, 0][..]), (isp::PARAR, &[][..])] {
                if let Err(e) = self.isp.orden_y_esperar(clase, datos) {
                    // Si la gráfica ya se durmió, ella lo apagó.
                    if e.causa != Causa::Suspendido {
                        fallos.push(e.en("parar el flujo").to_string());
                    }
                    break;
                }
            }
        }
        // Con el firmware parado ya nadie escribe en los búferes.
        let apagado = self.isp.apagar();
        for i in f.imagenes {
            self.isp.desmapear(i.gpu);
        }
        if let Some(e) = apagado.filter(|e| e.causa != Causa::Suspendido) {
            fallos.push(e.en("apagar el ISP").to_string());
        }
        fallos
    }

    /// Lo que contaron los anillos desde la última vez.
    fn atender_anillos(&mut self, sucesos: &mut Vec<Suceso>) -> Result<(), Fallo> {
        for anillo in isp::RESPUESTAS {
            while let Some(r) = self.isp.respuesta(anillo)? {
                if r.clase == isp::ORDEN_HECHA {
                    let [_, clase, estado, ..] = r.datos;
                    if estado & 0xffff == 1 {
                        return Err(Fallo::protocolo(format!(
                            "el firmware del ISP rechazó la orden {clase:#010x} (código {})",
                            estado >> 16
                        )));
                    }
                    continue;
                }
                if r.clase != isp::CUADRO_HECHO {
                    self.diario.anotar(format!("el ISP mandó un aviso {:#010x} que no se conoce", r.clase));
                    continue;
                }
                let meta = u64::from(r.datos[1]) << 32 | u64::from(r.datos[0]);
                let (habilitada, estado) = self.isp.leer_metadatos(meta)?;
                if !habilitada {
                    continue;
                }
                if !matches!(estado, SALTADO | LLENO | SUCIO) {
                    self.diario.anotar(format!("el ISP dio un búfer en el estado {estado}"));
                    continue;
                }
                let Some(f) = &mut self.flujo else { return Ok(()) };
                let Some(n) = f.cola.pop_front() else { continue };
                f.ultimo_ns = monotonico();
                if n < f.del_servicio {
                    sucesos.push(Suceso::Cuadro {
                        camara: 0,
                        indice: n as u32,
                        largo: f.abierto.largo,
                        marca_ns: f.ultimo_ns,
                        secuencia: f.secuencia,
                        defectuoso: estado != LLENO,
                    });
                    f.secuencia = f.secuencia.wrapping_add(1);
                } else if let Some(gpu) = f.imagenes.get(n).map(|i| i.gpu) {
                    entregar(&mut self.isp, &f.abierto, gpu)?;
                    f.cola.push_back(n);
                }
            }
        }
        if self.flujo.as_ref().is_some_and(|f| monotonico().saturating_sub(f.ultimo_ns) > SIN_CUADROS_NS) {
            return Err(Fallo::plazo("un cuadro del ISP"));
        }
        Ok(())
    }
}

impl Comun for CamaraIsp {
    fn describir(&self) -> String {
        let estado = match &self.flujo {
            Some(f) => format!(
                "capturando {}×{} {}, {} cuadros",
                f.abierto.ancho,
                f.abierto.alto,
                f.abierto.formato.nombre(),
                f.secuencia
            ),
            None if self.isp.tiene_puerta() => String::from("apagada"),
            None => String::from("sin el ISP: el servicio de video no lo ofrece"),
        };
        format!("Cámara integrada por el ISP4 de AMD: {estado}")
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.flujo.is_none() {
            return Vec::new();
        }
        let mut lineas = self.cerrar();
        lineas.push(String::from("cámara: la captura se cortó al dormir"));
        lineas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // El ISP se enciende de cero en cada captura.
        Ok(Reanudacion::default())
    }
}

impl ControladorCamara for CamaraIsp {
    fn quiere_puerta_isp(&self) -> bool {
        true
    }

    fn dar_puerta_isp(&mut self, puerta: Box<dyn PuertaIsp + Send>) {
        // Lo que hubiera era de la puerta anterior.
        self.cerrar();
        self.isp.dar(puerta);
    }

    fn camaras(&self) -> Vec<InfoCamara> {
        let modos = TAMANOS
            .iter()
            .flat_map(|&(ancho, alto)| {
                [Formato::Nv12, Formato::Yuy2]
                    .map(|formato| Modo { formato, ancho, alto, intervalos: Intervalos::Lista(alloc::vec![INTERVALO]) })
            })
            .collect();
        alloc::vec![InfoCamara {
            nombre: String::from("cámara integrada"),
            posicion: Posicion::Frontal,
            modos,
            ..Default::default()
        }]
    }

    fn preparar(&mut self, _camara: u8, pedido: &Pedido) -> Result<Abierto, Fallo> {
        if self.flujo.is_some() {
            return Err(Fallo::nuevo(Causa::Lleno, "la cámara ya está capturando"));
        }
        let formato = if pedido.formato == Formato::Yuy2 { Formato::Yuy2 } else { Formato::Nv12 };
        let (quiere_ancho, quiere_alto) =
            if pedido.ancho == 0 || pedido.alto == 0 { (1920, 1080) } else { (pedido.ancho, pedido.alto) };
        let (ancho, alto) = TAMANOS
            .into_iter()
            .min_by_key(|&(a, l)| u64::from(a.abs_diff(quiere_ancho)) + u64::from(l.abs_diff(quiere_alto)))
            .unwrap_or((1920, 1080));
        let linea = if formato == Formato::Nv12 { ancho } else { ancho * 2 };
        let largo = formato.largo(ancho, alto, linea).ok_or_else(|| Fallo::protocolo("modo sin largo"))?;
        let abierto = Abierto { formato, ancho, alto, intervalo: INTERVALO, linea, largo };
        self.preparado = Some(abierto);
        Ok(abierto)
    }

    fn iniciar(&mut self, _camara: u8, buferes: Vec<Arc<Bufer>>) -> Result<(), Fallo> {
        self.cerrar();
        let r = self.empezar(buferes);
        if r.is_err() {
            let diario = self.isp.ultimas_lineas();
            self.cerrar();
            return r.map_err(|mut e| {
                e.texto.push_str(&diario);
                e
            });
        }
        r
    }

    fn devolver(&mut self, _camara: u8, indice: u32) {
        let Some(f) = &mut self.flujo else { return };
        let n = indice as usize;
        if n >= f.del_servicio || f.cola.contains(&n) {
            return;
        }
        let Some(gpu) = f.imagenes.get(n).map(|i| i.gpu) else { return };
        match entregar(&mut self.isp, &f.abierto, gpu) {
            Ok(()) => f.cola.push_back(n),
            Err(e) => self.diario.avisar(format!("devolver un búfer al ISP: {e}")),
        }
    }

    fn detener(&mut self, _camara: u8) {
        for f in self.cerrar() {
            self.diario.avisar(f);
        }
    }

    fn proximo_plazo(&self) -> Option<i64> {
        self.flujo.as_ref().map(|_| monotonico().saturating_add(MIRAR_NS))
    }

    fn vencer(&mut self) -> Vec<Suceso> {
        let mut sucesos = Vec::new();
        if self.flujo.is_some()
            && let Err(mut e) = self.atender_anillos(&mut sucesos)
        {
            e.texto.push_str(&self.isp.ultimas_lineas());
            self.cerrar();
            sucesos.push(Suceso::Fallo { camara: 0, texto: e.texto });
        }
        sucesos
    }
}
