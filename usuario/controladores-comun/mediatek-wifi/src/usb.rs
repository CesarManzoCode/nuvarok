//! El chip por USB: los pedidos de fabricante con que se leen y escriben sus
//! registros y sus puntos bulk, con lecturas siempre encoladas.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, Transferencia, tipo};
use controlador::{Avisos, Causa, Fallo};

/// Plazo de un pedido de control.
const PLAZO_CONTROL: u32 = 500;
/// Transferencias de envío en vuelo por punto.
const EN_VUELO: usize = 32;

pub struct Usb {
    pub aparato: Box<dyn AparatoUsb>,
    /// Los puntos bulk en el orden del descriptor, que es el que numera el chip.
    pub entradas: Vec<u8>,
    pub salidas: Vec<u8>,
    avisos: Avisos,
    aviso_rx: u32,
    aviso_tx: u32,
    /// Id de cada lectura encolada y el índice de su punto.
    lecturas: Vec<(u64, usize)>,
    escrituras: Vec<(u64, usize)>,
    largo_rx: usize,
    perdido: bool,
    pub errores_rx: u64,
    pub errores_tx: u64,
    fallo: Option<String>,
}

impl Usb {
    /// Toma la interfaz de fabricante que tenga al menos esos puntos bulk.
    pub fn abrir(mut aparato: Box<dyn AparatoUsb>, avisos: Avisos, aviso_rx: u32, aviso_tx: u32, minimo_entradas: usize, minimo_salidas: usize) -> Result<Usb, Fallo> {
        let elegida = aparato.interfaces().into_iter().find_map(|i| {
            if i.clase != 0xff || i.alternativa != 0 {
                return None;
            }
            let de = |entrada: bool| -> Vec<u8> {
                i.puntos.iter().filter(|p| p.tipo == TipoPunto::Bulk && p.es_entrada() == entrada).map(|p| p.direccion).collect()
            };
            let (e, s) = (de(true), de(false));
            (e.len() >= minimo_entradas && s.len() >= minimo_salidas).then_some((i.numero, e, s))
        });
        let Some((numero, entradas, salidas)) = elegida else {
            return Err(Fallo::no_soportado("un aparato sin la interfaz de fabricante con los puntos bulk que usa el chip"));
        };
        aparato.tomar_interfaz(numero).map_err(|f| f.en("tomar la interfaz de Wi-Fi"))?;
        Ok(Usb {
            aparato,
            entradas,
            salidas,
            avisos,
            aviso_rx,
            aviso_tx,
            lecturas: Vec::new(),
            escrituras: Vec::new(),
            largo_rx: 0,
            perdido: false,
            errores_rx: 0,
            errores_tx: 0,
            fallo: None,
        })
    }

    fn anotar(&mut self, que: &str, f: &Fallo) {
        if f.causa == Causa::Ausente || self.aparato.ausente() {
            self.perdido = true;
        }
        self.fallo = Some(alloc::format!("{}: {}", que, f));
    }

    pub fn ausente(&self) -> bool {
        self.perdido || self.aparato.ausente()
    }

    pub fn ultimo_fallo(&self) -> Option<String> {
        self.fallo.clone()
    }

    pub fn control_leer(&mut self, pedido: u8, tipo_extra: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<usize, Fallo> {
        let p = Pedido { tipo: tipo::FABRICANTE | tipo_extra, pedido, valor, indice };
        self.aparato.control_entrada(p, destino, PLAZO_CONTROL).inspect_err(|f| {
            self.fallo = Some(alloc::format!("pedido {:#04x} de {:#06x}{:04x}: {}", pedido, valor, indice, f));
        })
    }

    pub fn control_escribir(&mut self, pedido: u8, tipo_extra: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::FABRICANTE | tipo_extra, pedido, valor, indice };
        self.aparato.control_salida(p, datos, PLAZO_CONTROL).inspect_err(|f| {
            self.fallo = Some(alloc::format!("pedido {:#04x} a {:#06x}{:04x}: {}", pedido, valor, indice, f));
        })
    }

    /// Un registro de 32 bits por un pedido con la dirección en `wValue:wIndex`;
    /// todo unos si el pedido falla.
    pub fn leer32(&mut self, pedido: u8, tipo_extra: u8, direccion: u32) -> u32 {
        let mut b = [0u8; 4];
        if self.perdido {
            return u32::MAX;
        }
        match self.control_leer(pedido, tipo_extra, (direccion >> 16) as u16, direccion as u16, &mut b) {
            Ok(4) => u32::from_le_bytes(b),
            Ok(_) => u32::MAX,
            Err(f) => {
                self.anotar("leer un registro", &f);
                u32::MAX
            }
        }
    }

    pub fn escribir32(&mut self, pedido: u8, tipo_extra: u8, direccion: u32, valor: u32) {
        if self.perdido {
            return;
        }
        if let Err(f) = self.control_escribir(pedido, tipo_extra, (direccion >> 16) as u16, direccion as u16, &valor.to_le_bytes()) {
            self.anotar("escribir un registro", &f);
        }
    }

    /// Un envío que se espera a que termine (órdenes y firmware).
    pub fn mandar(&mut self, salida: usize, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        let Some(&punto) = self.salidas.get(salida) else {
            return Err(Fallo::protocolo(alloc::format!("no hay un punto de salida {}", salida)));
        };
        self.aparato.escribir(punto, datos, plazo_ms).inspect_err(|f| {
            self.fallo = Some(alloc::format!("mandar {} bytes por el punto {:#04x}: {}", datos.len(), punto, f));
        })
    }

    pub fn hay_lugar(&self, salida: usize) -> bool {
        self.escrituras.iter().filter(|(_, i)| *i == salida).count() < EN_VUELO
    }

    /// Encola un envío; `false` si el punto está lleno o no se pudo.
    pub fn enviar(&mut self, salida: usize, datos: Vec<u8>) -> bool {
        if self.perdido || !self.hay_lugar(salida) {
            return false;
        }
        let Some(&punto) = self.salidas.get(salida) else { return false };
        match self.aparato.encolar(punto, Transferencia::Escribir(datos, false), &self.avisos, self.aviso_tx) {
            Ok(id) => {
                self.escrituras.push((id, salida));
                true
            }
            Err(f) => {
                self.errores_tx = self.errores_tx.saturating_add(1);
                self.anotar("encolar un envío", &f);
                false
            }
        }
    }

    /// Recoge los envíos terminados; devuelve cuántos por punto liberaron lugar.
    pub fn recoger_envios(&mut self) -> Vec<usize> {
        let mut listos = Vec::new();
        let mut i = 0;
        while i < self.escrituras.len() {
            let (id, salida) = self.escrituras[i];
            match self.aparato.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => {
                    i += 1;
                    continue;
                }
                Ok(_) => {}
                Err(f) => {
                    self.errores_tx = self.errores_tx.saturating_add(1);
                    self.anotar("un envío", &f);
                }
            }
            listos.push(salida);
            self.escrituras.remove(i);
        }
        listos
    }

    fn pedir(&mut self, entrada: usize) {
        let Some(&punto) = self.entradas.get(entrada) else { return };
        match self.aparato.encolar(punto, Transferencia::Leer(self.largo_rx), &self.avisos, self.aviso_rx) {
            Ok(id) => self.lecturas.push((id, entrada)),
            Err(f) => self.anotar("encolar una lectura", &f),
        }
    }

    /// Deja `por_punto` lecturas de `largo` bytes en los primeros `puntos` de entrada.
    pub fn escuchar(&mut self, puntos: usize, por_punto: usize, largo: usize) {
        self.largo_rx = largo;
        for e in 0..puntos.min(self.entradas.len()) {
            for _ in 0..por_punto {
                self.pedir(e);
            }
        }
    }

    /// Lo que llegó, con el índice de su punto; cada lectura se vuelve a encolar.
    pub fn recibidos(&mut self) -> Vec<(usize, Vec<u8>)> {
        let mut llegados = Vec::new();
        let mut i = 0;
        let mut repetir = Vec::new();
        while i < self.lecturas.len() {
            let (id, entrada) = self.lecturas[i];
            match self.aparato.recoger(id) {
                Err(f) if f.causa == Causa::Lleno => {
                    i += 1;
                    continue;
                }
                Ok(mut t) => {
                    t.datos.truncate(t.largo);
                    if !t.datos.is_empty() {
                        llegados.push((entrada, t.datos));
                    }
                    repetir.push(entrada);
                }
                Err(f) => {
                    self.errores_rx = self.errores_rx.saturating_add(1);
                    self.anotar("una lectura", &f);
                    if !self.ausente() && f.causa != Causa::Suspendido {
                        if let Some(&punto) = self.entradas.get(entrada) {
                            let _ = self.aparato.despejar(punto);
                        }
                        repetir.push(entrada);
                    }
                }
            }
            self.lecturas.remove(i);
        }
        // Un punto que falla sin parar no se vuelve a pedir: daría vueltas.
        if self.errores_rx < 1000 {
            for e in repetir {
                self.pedir(e);
            }
        }
        llegados
    }

    /// Cancela lo encolado (al suspender, apagar o reiniciar).
    pub fn cancelar_todo(&mut self) {
        for &p in self.entradas.iter().chain(self.salidas.iter()) {
            let _ = self.aparato.cancelar(p);
        }
        for (id, _) in self.lecturas.drain(..).chain(self.escrituras.drain(..)) {
            let _ = self.aparato.recoger(id);
        }
    }
}
