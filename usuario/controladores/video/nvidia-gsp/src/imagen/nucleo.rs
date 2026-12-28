//! El canal del núcleo de la pantalla: las cabezas (que hacen los tiempos y
//! mandan la imagen), los codificadores y a quién pertenece cada ventana. Nada
//! entra hasta `actualizar`.

use alloc::rc::Rc;

use controlador::familias::video::Modo;
use controlador::{Fallo, espera};
use pantalla::dsc;

use crate::chip::{ClasesPantalla, Generacion};
use crate::imagen::canal::{Canal, Cual};
use crate::imagen::compresion::Compresion;
use crate::imagen::curva::{self, Curva, Matriz, Salida};
use crate::imagen::instancia;
use crate::imagen::ventana::Escala;
use crate::memoria::BuferVideo;
use crate::rm::Cliente;

/// Ventanas por cabeza: la principal y la de encima.
pub const VENTANAS: u32 = 2;

/// Los formatos que puede llevar una ventana: RGB de 1 a 8 bytes, y lo que
/// agregan YCbCr 4:2:2 y 4:2:0 en dos planos, de 8 y de más bits.
const RGB: u32 = 0xf;
const YCC: u32 = 1 << 4 | 1 << 7 | 1 << 13;

/// Un modo como lo cuenta el motor, desde el principio de la sincronía.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tiempos {
    pub total: (u32, u32),
    pub fin_sinc: (u32, u32),
    pub fin_blanqueo: (u32, u32),
    pub inicio_blanqueo: (u32, u32),
}

impl Tiempos {
    pub fn de(m: &Modo) -> Tiempos {
        let fin = (
            m.h_total.saturating_sub(m.h_sinc_inicio).saturating_sub(1),
            m.v_total.saturating_sub(m.v_sinc_inicio).saturating_sub(1),
        );
        Tiempos {
            total: (m.h_total, m.v_total),
            fin_sinc: (
                m.h_sinc_fin.saturating_sub(m.h_sinc_inicio).saturating_sub(1),
                m.v_sinc_fin.saturating_sub(m.v_sinc_inicio).saturating_sub(1),
            ),
            fin_blanqueo: fin,
            inicio_blanqueo: (fin.0 + m.ancho, fin.1 + m.alto),
        }
    }

    /// El modo que tiene estos tiempos.
    pub fn modo(&self, reloj_khz: u32) -> Modo {
        let ancho = self.inicio_blanqueo.0.saturating_sub(self.fin_blanqueo.0);
        let alto = self.inicio_blanqueo.1.saturating_sub(self.fin_blanqueo.1);
        let h = self.total.0.saturating_sub(self.fin_blanqueo.0 + 1);
        let v = self.total.1.saturating_sub(self.fin_blanqueo.1 + 1);
        Modo {
            ancho,
            alto,
            reloj_khz,
            h_total: self.total.0,
            h_sinc_inicio: h,
            h_sinc_fin: h + self.fin_sinc.0 + 1,
            v_total: self.total.1,
            v_sinc_inicio: v,
            v_sinc_fin: v + self.fin_sinc.1 + 1,
            ..Modo::default()
        }
    }

    /// Las líneas quietas de antes y de después de la imagen.
    pub fn quietas(&self, alto: u32) -> (u32, u32) {
        let antes = self.fin_blanqueo.1 + 1;
        (antes, self.total.1.saturating_sub(antes + alto))
    }
}

/// Los números de los bits prendidos.
pub fn bits(m: u32) -> impl Iterator<Item = u32> {
    (0..32).filter(move |n| m >> n & 1 != 0)
}

/// Las ventanas de unas cabezas, que van de a dos.
pub fn ventanas_de(cabezas: u32) -> impl Iterator<Item = u32> {
    bits(cabezas).flat_map(|h| h * VENTANAS..(h + 1) * VENTANAS)
}

fn par(p: (u32, u32)) -> u32 {
    p.1 << 16 | p.0 & 0xffff
}

/// Lo que manda una cabeza.
#[derive(Clone, Copy, Debug)]
pub struct Senal {
    pub modo: Modo,
    /// Bits por color en el cable.
    pub bits: u8,
    /// La imagen tiene más bits que el cable: se reparte el error entre cuadros.
    pub trama: bool,
    pub salida: Salida,
}

pub struct Nucleo {
    canal: Canal,
    /// Las clases de Blackwell llevan direcciones y no nombres.
    directo: bool,
    empaqueta_420: bool,
    /// Lo que mide el grupo de métodos de una cabeza.
    paso: u32,
    avisos: Rc<BuferVideo>,
    /// Las ventanas a las que se les dejó escalar, un bit por cada una.
    escaladas: u32,
    /// Las cabezas con la compresión puesta, y con el blanqueo alargado.
    comprimidas: u32,
    alargadas: u32,
}

impl Nucleo {
    pub fn nuevo(c: &Rc<Cliente>, clases: &ClasesPantalla, avisos: &Rc<BuferVideo>) -> Result<Nucleo, Fallo> {
        let generacion = c.rm.b.chip.generacion;
        let directo = generacion >= Generacion::Gb20x;
        Ok(Nucleo {
            canal: Canal::nuevo(c, clases.raiz << 16, clases.nucleo, Cual::Nucleo)?,
            directo,
            empaqueta_420: generacion >= Generacion::Ampere,
            paso: if directo { 0x800 } else { 0x400 },
            avisos: avisos.clone(),
            escaladas: 0,
            comprimidas: 0,
            alargadas: 0,
        })
    }

    pub fn numero(&self) -> u32 {
        self.canal.numero()
    }

    /// Las salidas YCbCr 4:2:0 las hace el motor desde Ampere.
    pub fn hace_420(&self) -> bool {
        self.empaqueta_420
    }

    fn cabeza(&mut self, h: u32, metodo: u32, valores: &[u32]) {
        self.canal.poner(0x2000 + h * self.paso + metodo, valores);
    }

    /// Lo que vale para todo: qué puede tener cada ventana y de quién es.
    /// `cabezas` es un bit por cada una que hay.
    pub fn preparar(&mut self, cabezas: u32) {
        if !self.directo {
            self.canal.poner(0x208, &[instancia::AVISOS]);
        }
        for v in ventanas_de(cabezas) {
            let g = 0x1000 + v * 0x80;
            self.canal.poner(g + 4, &[RGB, 0]);
            // 32767 puntos por línea, con curva de entrada y sin escalar.
            self.canal.poner(g + 0x10, &[0x7fff | 1 << 16 | 1 << 20]);
            if self.directo {
                self.canal.poner(g + 0x14, &[1 << v]);
            }
        }
        for h in bits(cabezas) {
            // Puntero de 256, curva de salida y dos líneas para escalar.
            self.cabeza(h, 0x30, &[4 | 1 << 4 | 1 << 12]);
            if self.directo {
                self.cabeza(h, 0x60, &[1 << h]);
                self.canal.poner(0x6000 + h * 0x200, &[0]);
            }
        }
    }

    /// Le da a cada cabeza sus dos ventanas. Va en una actualización sola: las
    /// ventanas no pueden entrar en la misma en que cambian de dueño.
    pub fn repartir(&mut self, cabezas: u32) {
        for v in ventanas_de(cabezas) {
            self.canal.poner(0x1000 + v * 0x80, &[v / VENTANAS]);
        }
    }

    /// Si una ventana puede llevar YCbCr: cuesta ancho de banda reservado.
    pub fn formatos(&mut self, ventana: u32, ycc: bool) {
        self.canal.poner(0x1004 + ventana * 0x80, &[RGB | if ycc { YCC } else { 0 }]);
    }

    /// Cuánto puede escalar una ventana; como los formatos, cuesta ancho de
    /// banda reservado. Sin haber escalado nunca no se escribe nada.
    pub fn escala(&mut self, ventana: u32, e: Escala) {
        if e == Escala::IGUAL && self.escaladas >> ventana & 1 == 0 {
            return;
        }
        self.escaladas |= 1 << ventana;
        let puntos = if e == Escala::IGUAL { 0x7fff } else { e.puntos };
        let g = 0x1000 + ventana * 0x80;
        self.canal.poner(g + 0x0c, &[e.v << 16 | e.h]);
        // Con curva de entrada, dos tomas y, si hace falta, agrandando.
        self.canal.poner(g + 0x10, &[puntos | 1 << 16 | 1 << 20 | u32::from(e.agranda) << 24]);
    }

    /// Los tiempos y los colores de una cabeza.
    /// Con qué se comprime lo que sale de una cabeza.
    pub fn compresion(&mut self, h: u32, c: Option<&Compresion>) {
        // GB20x corre un bit los campos del paquete y cambia el sentido de dónde va.
        let nuevo = self.directo;
        let Some(c) = c else {
            // Sin haber comprimido nunca no se escribe nada.
            if self.comprimidas >> h & 1 != 0 {
                self.cabeza(h, 0x2d4, &[0]);
                self.cabeza(h, 0x2d8, &[0]);
                if self.alargadas >> h & 1 != 0 {
                    self.cabeza(h, 0x364, &[0]);
                }
                self.comprimidas &= !(1 << h);
                self.alargadas &= !(1 << h);
            }
            return;
        };
        self.comprimidas |= 1 << h;
        let umbral = 2u32 << u32::from(c.bits.saturating_sub(8)).min(8);
        // Encendido y con precisión entera en el historial; por DisplayPort se
        // fuerza su reinicio y por HDMI se reinicia solo.
        let reinicio = if c.hdmi.is_some() { 1 << 3 } else { 1 << 5 };
        self.cabeza(h, 0x2d4, &[1 | 1 << 4 | reinicio | umbral << 6]);
        let (en_vblank, medida) = match c.hdmi {
            Some(_) => (true, 0x21),
            None => (false, 0x1f),
        };
        let lugar = u32::from(en_vblank != nuevo);
        self.cabeza(h, 0x2d8, &[1 | lugar << 1 | medida << if nuevo { 3 } else { 2 }]);
        let cabecera = match c.hdmi {
            Some(_) => 0x7f,
            None => u32::from_le_bytes(dsc::CABECERA_DP),
        };
        self.cabeza(h, 0x2dc, &[cabecera]);
        self.cabeza(h, 0x2e0, &c.pps);
        if let Some(x) = c.hdmi {
            self.alargadas |= 1 << h;
            self.cabeza(h, 0x364, &[x.retraso.0 | x.retraso.1 << 16, x.activos_bytes | x.activos_tri << 16, x.blanqueo_tri]);
        }
    }

    pub fn senal(&mut self, h: u32, s: &Senal) {
        let m = &s.modo;
        let t = Tiempos::de(m);
        let medida = m.alto << 16 | m.ancho;
        self.cabeza(h, 0x4c, &[medida]);
        self.cabeza(h, 0x48, &[0]);
        self.cabeza(h, 0x58, &[medida, 0]);
        // Sin escalar: la escala 1 lleva 10 bits de fracción.
        self.cabeza(h, 0x2c, &[0x400 << 16 | 0x400]);
        self.cabeza(h, 0x14, &[0]);
        self.cabeza(h, 0x64, &[par(t.total), par(t.fin_sinc), par(t.fin_blanqueo), par(t.inicio_blanqueo)]);
        self.cabeza(h, 0x74, &[1]);
        self.cabeza(h, 0x78, &[0]);
        let (antes, despues) = t.quietas(m.alto);
        self.cabeza(h, 0x218, &[antes.min(0x7fff) | despues.min(0x7fff) << 16]);
        let hz = u64::from(m.reloj_khz) * 1000;
        self.cabeza(h, 0x0c, &[hz as u32 & 0x7fff_ffff]);
        self.cabeza(h, 0x28, &[hz as u32 & 0x7fff_ffff]);
        if self.directo {
            let alto = (hz >> 31) as u32 & 0xf;
            self.cabeza(h, 0xc0, &[alto, alto]);
        }
        self.cabeza(h, 0x1c, &[0]);
        self.cabeza(h, 0x80, &[0]);
        let por_mitades = s.salida.a_la_mitad;
        self.cabeza(h, 0x08, &[u32::from(por_mitades) << 3]);
        self.cable(h, s);
        self.colores(h, &s.salida, por_mitades);
    }

    fn cable(&mut self, h: u32, s: &Senal) {
        let profundidad = match s.bits {
            6 => 1,
            10 => 5,
            _ => 4,
        };
        // 0x3f: ninguna ventana manda paquetes.
        let v = u32::from(!s.modo.h_positivo) << 2 | u32::from(!s.modo.v_positivo) << 3 | profundidad << 4 | 0x3f << 26;
        self.cabeza(h, 0x04, &[v]);
        let trama = match s.bits {
            _ if !s.trama => 0,
            6 => 1 | 2 << 8,
            10 => 1 | 2 << 4 | 2 << 8,
            _ => 1 | 1 << 4 | 2 << 8,
        };
        self.cabeza(h, 0x18, &[trama]);
    }

    fn colores(&mut self, h: u32, s: &Salida, por_mitades: bool) {
        let filtro = if por_mitades { 1 << 3 | 1 << 4 } else { 0 };
        self.cabeza(h, 0x00, &[s.espacio() | filtro | u32::from(s.limitado) << 28]);
        self.cabeza(h, 0x238, &s.recorte());
        match s.conversion() {
            Some(m) => {
                self.cabeza(h, 0x29c, &[1]);
                self.cabeza(h, 0x2a0, &curva::en_fila(&m));
            }
            None => self.cabeza(h, 0x29c, &[0]),
        }
    }

    /// La curva de salida y la matriz que va antes de ella.
    pub fn curva(&mut self, h: u32, c: &Curva, matriz: Option<&Matriz>) {
        match matriz {
            Some(m) => {
                self.cabeza(h, 0x244, &curva::en_fila(m));
                self.cabeza(h, 0x240, &[1]);
            }
            None => self.cabeza(h, 0x240, &[0]),
        }
        // Interpola y se entra con 10 bits.
        self.cabeza(h, 0x280, &[1 | 2 << 2 | curva::MEDIDA << 8, 0xffff_ffff]);
        let d = c.direccion();
        if self.directo {
            self.cabeza(h, 0x158, &[(d >> 32) as u32, directa(d)]);
        } else {
            self.cabeza(h, 0x288, &[instancia::VIDEO, (d >> 8) as u32]);
        }
    }

    /// El puntero: dónde está su imagen, su lado y la punta.
    pub fn cursor(&mut self, h: u32, forma: Option<(u64, u32, (u32, u32))>) {
        let Some((d, lado, (x, y))) = forma else {
            self.cabeza(h, 0x9c, &[0]);
            if self.directo {
                self.cabeza(h, 0x178, &[0]);
            } else {
                self.cabeza(h, 0x88, &[0]);
            }
            return;
        };
        if self.directo {
            self.cabeza(h, 0x170, &[(d >> 32) as u32]);
            self.cabeza(h, 0x178, &[directa(d)]);
        } else {
            self.cabeza(h, 0x88, &[instancia::VIDEO]);
            self.cabeza(h, 0x90, &[(d >> 8) as u32]);
        }
        let medida = lado.trailing_zeros().saturating_sub(5).min(3);
        self.cabeza(h, 0x9c, &[1 << 31 | 0xcf | medida << 8 | (x & 0xff) << 12 | (y & 0xff) << 20]);
        // Premultiplicado: el color entero, y debajo lo que el alfa deja ver.
        self.cabeza(h, 0xa0, &[0xff | 2 << 8 | 7 << 12]);
    }

    /// Frecuencia variable: la cabeza espera a que haya un cuadro nuevo, `us`
    /// como mucho.
    pub fn variable(&mut self, h: u32, us: Option<u32>) {
        match us {
            Some(us) => {
                self.cabeza(h, 0x34, &[1 | 1 << 2 | 1 << 12]);
                self.cabeza(h, 0x1a8, &[1 | u32::from(us != 0) << 2 | us.min(0x3f_ffff) << 4]);
            }
            None => {
                self.cabeza(h, 0x34, &[1 << 12]);
                self.cabeza(h, 0x1a8, &[0]);
            }
        }
    }

    pub fn pantalla(&mut self, h: u32, id: u32) {
        self.cabeza(h, 0x20, &[id]);
    }

    /// Qué cabezas (un bit cada una) salen por un codificador, y cómo.
    pub fn codificador(&mut self, cual: u32, cabezas: u32, protocolo: u32) {
        self.canal.poner(0x300 + cual * 0x20, &[cabezas | protocolo << 8]);
    }

    /// Hace entrar lo escrito junto con las `ventanas` y los `cursores` dados.
    /// Con `avisa`, `termino` dice cuándo ya está.
    pub fn actualizar(&mut self, ventanas: u32, cursores: u32, avisa: bool) -> Result<(), Fallo> {
        if avisa {
            self.avisos.escribir32(0, 0);
            self.avisos.video().asentar();
            if self.directo {
                let d = self.avisos.inicio();
                self.canal.poner(0x260, &[(d >> 32) as u32, directa(d)]);
            }
            self.canal.poner(0x20c, &[1 << 12]);
        }
        self.canal.poner(0x218, &[cursores, ventanas]);
        self.canal.poner(0x200, &[1]);
        if avisa {
            self.canal.poner(0x20c, &[0]);
        }
        self.canal.mandar()
    }

    /// Espera a que la última actualización con aviso haya entrado.
    pub fn termino(&self) -> Result<(), Fallo> {
        // En los dos bits de arriba, 2 es terminado.
        if espera::hasta(2_000_000, || self.avisos.leer32(0) >> 30 == 2) {
            return Ok(());
        }
        let f = Fallo::plazo("que la pantalla tome un cambio");
        Err(Fallo::nuevo(f.causa, alloc::format!("{}; {}", f.texto, self.canal.describir())))
    }

    pub fn describir(&self) -> alloc::string::String {
        self.canal.describir()
    }
}

/// Una dirección de memoria de video en los canales de Blackwell: lineal y encendida.
pub fn directa(d: u64) -> u32 {
    d as u32 & !0xf | 1 << 2 | 1
}
