//! El estado de cada puesto, la cola de pedidos (uno en vuelo) y lo que llega
//! sin pedirlo.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::{Duracion, Instante};
use controlador::familias::entrada::{
    Ajuste, Cambios, Capacidades, InfoAparato, PASOS_RUEDA, Salida, Suceso, boton, clase,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};
use hid::dispositivo::aparato;
use hid::interprete::Interprete;
use hid::luces::LucesLogitech;
use hid::{Datos, Previo, Protocolo, TipoInforme, Transporte};

use crate::emparejar::{
    AVISO_CERRADURA, AVISO_CLAVE, AVISO_DESCUBRIMIENTO, AVISO_EMPAREJADO, AVISO_HALLADO, Hallazgo, ID_RECEPTOR, Receptor,
};

pub const CORTO: u8 = 0x10;
pub const LARGO: u8 = 0x11;

/// El índice del receptor mismo y el de un aparato directo.
pub const PROPIO: u8 = 0xff;
/// Nuestro número de programa en los pedidos HID++ 2.0.
const PROGRAMA: u8 = 0x0a;

pub const PONER_REGISTRO: u8 = 0x80;
pub const LEER_REGISTRO: u8 = 0x81;
const ERROR_1: u8 = 0x8f;
const ERROR_2: u8 = 0xff;
const AVISO_DESENLACE: u8 = 0x40;
const AVISO_ENLACE: u8 = 0x41;

const REG_AVISOS: u8 = 0x00;
const REG_CONEXION: u8 = 0x02;
pub const REG_BATERIA: u8 = 0x07;
pub const REG_CARGA: u8 = 0x0d;
/// Avisos de enlace y «hay programa».
const AVISOS: [u8; 3] = [0x00, 0x09, 0x00];

const PLAZO: Duracion = Duracion::desde_ms(1500);
const MAX_COLA: usize = 256;
pub const MAX_PUESTOS: u8 = 6;

/// Las funciones que se buscan en cada aparato, en este orden.
pub const FUNCIONES: [u16; 9] = [0x0005, 0x1000, 0x1001, 0x1004, 0x2121, 0x2201, 0x1b04, 0x2110, 0x2111];
pub const F_NOMBRE: usize = 0;
pub const F_NIVEL: usize = 1;
pub const F_VOLTAJE: usize = 2;
pub const F_UNIFICADA: usize = 3;
pub const F_RUEDA: usize = 4;
pub const F_RESOLUCION: usize = 5;
pub const F_BOTONES: usize = 6;
pub const F_EMBRAGUE: usize = 7;
pub const F_EMBRAGUE_2: usize = 8;

/// Para qué se hizo un pedido.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Para {
    Nada,
    Version,
    Indice(usize),
    LargoNombre,
    Nombre,
    Bateria(usize),
    Carga10,
    Estado10,
    CapRueda,
    CuentaBotones,
    Boton(u8),
    Emparejar,
    Desemparejar,
}

#[derive(Clone, Copy)]
pub struct Pedido {
    pub puesto: u8,
    pub para: Para,
    informe: u8,
    sub: u8,
    direccion: u8,
    params: [u8; 16],
}

impl Pedido {
    pub fn armar(puesto: u8, para: Para, informe: u8, sub: u8, direccion: u8, p: &[u8]) -> Pedido {
        let mut params = [0; 16];
        for (d, o) in params.iter_mut().zip(p) {
            *d = *o;
        }
        Pedido { puesto, para, informe, sub, direccion, params }
    }

    /// Una función de HID++ 2.0.
    pub fn funcion(puesto: u8, para: Para, indice: u8, funcion: u8, p: &[u8]) -> Pedido {
        Pedido::armar(puesto, para, LARGO, indice, funcion << 4 | PROGRAMA, p)
    }

    /// Un registro de HID++ 1.0.
    pub fn registro(puesto: u8, para: Para, sub: u8, registro: u8, p: &[u8]) -> Pedido {
        Pedido::armar(puesto, para, CORTO, sub, registro, p)
    }
}

#[derive(Default)]
pub struct Puesto {
    pub conectado: bool,
    pub clase: u32,
    pub nombre: Vec<u8>,
    pub largo_nombre: usize,
    pub indices: [Option<u8>; 9],
    pub bateria: bool,
    /// Muescas de la rueda por diente, si se desvió a HID++.
    pub rueda: Option<u8>,
    /// Los botones de más que se desviaron.
    pub botones: Vec<u16>,
    pub previo: Previo,
    /// Sus luces de color; se averiguan de nuevo con cada enlace.
    pub luces: Option<LucesLogitech>,
}

pub struct Logitech {
    pub datos: Datos,
    pub interprete: Option<Interprete>,
    /// El 0 es el aparato directo; del 1 al 6, los del receptor.
    pub puestos: [Puesto; 7],
    pub cola: VecDeque<Pedido>,
    en_vuelo: Option<(Pedido, Instante)>,
    pub hallazgo: Hallazgo,
    /// Los colores que el usuario puso: (puesto, zona, color). Se reponen.
    colores: Vec<(u8, u8, [u8; 3])>,
}

impl Logitech {
    pub fn nuevo(datos: Datos, interprete: Option<Interprete>) -> Logitech {
        Logitech { datos, interprete, puestos: Default::default(), cola: VecDeque::new(), en_vuelo: None, hallazgo: Hallazgo::default(), colores: Vec::new() }
    }

    pub fn directo(&self) -> bool {
        self.interprete.is_some()
    }

    /// El número de puesto en la tabla para un índice del protocolo.
    pub fn puesto(&mut self, indice: u8) -> Option<&mut Puesto> {
        let n = if indice == PROPIO { self.directo().then_some(0) } else { (indice <= MAX_PUESTOS).then_some(indice) };
        n.filter(|_| indice != 0).and_then(|n| self.puestos.get_mut(usize::from(n)))
    }

    /// Manda lo encolado y devuelve el fallo si no se pudo.
    pub fn despachar(&mut self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        let mut cambios = Cambios::default();
        self.avanzar(t, &mut cambios);
        match cambios.notas.pop() {
            Some(n) => Err(Fallo::protocolo(n)),
            None => Ok(()),
        }
    }

    /// El `id` de aparato de entrada de un puesto.
    pub fn id(&self, indice: u8) -> u16 {
        match &self.interprete {
            Some(i) => i.aparatos().first().map_or(0, |a| a.id),
            None => u16::from(indice),
        }
    }

    pub fn pedir(&mut self, p: Pedido) {
        if self.cola.len() < MAX_COLA {
            self.cola.push_back(p);
        }
    }

    fn escribir(t: &mut dyn Transporte, p: &Pedido) -> Result<(), Fallo> {
        let mut r = [0u8; 20];
        r[..4].copy_from_slice(&[p.informe, p.puesto, p.sub, p.direccion]);
        r[4..].copy_from_slice(&p.params);
        let largo = if p.informe == CORTO { 7 } else { 20 };
        t.poner(TipoInforme::Salida, p.informe, &r[..largo])
    }

    /// Manda el siguiente pedido si no hay uno en vuelo.
    fn avanzar(&mut self, t: &mut dyn Transporte, cambios: &mut Cambios) {
        while self.en_vuelo.is_none() {
            let Some(p) = self.cola.pop_front() else { return };
            match Self::escribir(t, &p) {
                Ok(()) => self.en_vuelo = Some((p, Instante::ahora().mas(PLAZO))),
                Err(e) => cambios.notas.push(format!("pedido al puesto {}: {}", p.puesto, e)),
            }
        }
    }

    /// Empieza a averiguar las luces de cada aparato enlazado que falte.
    fn buscar_luces(&mut self, t: &mut dyn Transporte, cambios: &mut Cambios) {
        for n in 0..self.puestos.len() {
            let p = &mut self.puestos[n];
            if !p.conectado || p.luces.is_some() {
                continue;
            }
            let indice = if n == 0 { PROPIO } else { n as u8 };
            let mut luces = LucesLogitech::nuevo(indice);
            let primero = luces.empezar();
            p.luces = Some(luces);
            if let Err(e) = t.poner(TipoInforme::Salida, LARGO, &primero) {
                cambios.notas.push(format!("luces del puesto {}: {}", indice, e));
            }
        }
    }

    /// Si el informe es de unas luces, lo consume y sigue con ellas; al acabar
    /// de averiguarlas, repone los colores.
    fn de_luces(&mut self, t: &mut dyn Transporte, d: &[u8], cambios: &mut Cambios) -> bool {
        for n in 0..self.puestos.len() {
            let Some(luces) = self.puestos[n].luces.as_mut() else { continue };
            let antes = luces.zonas().len();
            let Some(siguiente) = luces.informe(d) else { continue };
            let indice = if n == 0 { PROPIO } else { n as u8 };
            let mut mandar: Vec<[u8; 20]> = siguiente.into_iter().collect();
            if antes == 0 && !luces.zonas().is_empty() {
                for &(_, zona, color) in self.colores.iter().filter(|c| c.0 == indice) {
                    mandar.extend(luces.color(zona, color).into_iter().flatten());
                }
            }
            for m in mandar {
                if let Err(e) = t.poner(TipoInforme::Salida, LARGO, &m) {
                    cambios.notas.push(format!("luces del puesto {}: {}", indice, e));
                }
            }
            return true;
        }
        false
    }

    fn enlace(&mut self, indice: u8, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) {
        if indice == 0 || indice > MAX_PUESTOS {
            return;
        }
        let id = u16::from(indice);
        let p = &mut self.puestos[usize::from(indice)];
        // Bit 6: el enlace no está establecido.
        let conectado = d[2] == AVISO_ENLACE && d[4] & 0x40 == 0;
        if d[2] == AVISO_DESENLACE && d[3] != 0x02 {
            return;
        }
        p.previo.soltar(id, salida);
        if !conectado && !p.conectado {
            return;
        }
        *p = Puesto { conectado, ..Puesto::default() };
        cambios.aparatos = true;
        self.cola.retain(|q| q.puesto != indice);
        if conectado {
            self.puestos[usize::from(indice)].clase = match d[4] & 0x0f {
                1 | 3 => clase::TECLADO,
                9 => clase::PANEL,
                _ => clase::RATON,
            };
            self.sondear(indice);
        }
    }

    fn evento(&mut self, indice: u8, d: &[u8], salida: &mut Salida) {
        let id = self.id(indice);
        let Some(p) = self.puesto(indice) else { return };
        let (funcion, evento) = (d[2], d[3] >> 4);
        let cual = p.indices.iter().position(|i| *i == Some(funcion));
        match (cual, evento) {
            (Some(n @ (F_NIVEL | F_VOLTAJE | F_UNIFICADA)), 0) if d.len() >= 7 => sondeo_bateria(id, n, &d[4..], salida),
            (Some(F_RUEDA), 0) if p.rueda.is_some() && d.len() >= 7 => {
                let fina = d[4] & 0x10 != 0;
                let delta = i32::from(i16::from_be_bytes([d[5], d[6]]));
                let por_diente = if fina { i32::from(p.rueda.unwrap_or(1).max(1)) } else { 1 };
                let vertical = delta * PASOS_RUEDA / por_diente;
                if vertical != 0 {
                    salida.push((id, Suceso::Rueda { vertical, horizontal: 0 }));
                }
            }
            (Some(F_BOTONES), 0) if d.len() >= 12 => {
                // Hasta cuatro controles pulsados a la vez.
                let pulsados: Vec<u16> = d[4..12].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                for n in 0..p.botones.len() {
                    let cid = p.botones[n];
                    p.previo.boton(id, boton::GENERICO + 1 + n as u16, pulsados.contains(&cid), salida);
                }
            }
            _ => {}
        }
    }

    fn hidpp(&mut self, d: &[u8], salida: &mut Salida, cambios: &mut Cambios) {
        if d.len() < 7 {
            return;
        }
        let (indice, sub, direccion) = (d[1], d[2], d[3]);
        if let Some((p, _)) = self.en_vuelo
            && p.puesto == indice
        {
            if sub == p.sub && direccion == p.direccion {
                self.en_vuelo = None;
                self.respuesta(p, &d[4..], salida, cambios);
                return;
            }
            if (sub == ERROR_1 || sub == ERROR_2) && direccion == p.sub && d[4] == p.direccion {
                self.en_vuelo = None;
                self.error(p, sub, d[5], cambios);
                return;
            }
        }
        match sub {
            AVISO_ENLACE | AVISO_DESENLACE if !self.directo() => self.enlace(indice, d, salida, cambios),
            AVISO_CERRADURA | AVISO_CLAVE | AVISO_HALLADO | AVISO_DESCUBRIMIENTO | AVISO_EMPAREJADO
                if !self.directo() =>
            {
                self.aviso_de_receptor(d, cambios)
            }
            // Los avisos de HID++ 2.0 llevan el número de programa en cero.
            0x00..0x40 if direccion & 0x0f == 0 => self.evento(indice, d, salida),
            _ => {}
        }
    }
}

/// El porcentaje y si carga, según la función que lo dio.
pub fn sondeo_bateria(id: u16, funcion: usize, d: &[u8], salida: &mut Salida) {
    if d.len() < 3 {
        return;
    }
    // 0 descarga, 1 carga, 2 casi llena, 3 llena, 4 carga lenta.
    let carga = |estado: u8| match estado {
        0 | 3 => Some(false),
        1 | 2 | 4 => Some(true),
        _ => None,
    };
    let (porcentaje, cargando) = match funcion {
        F_VOLTAJE => {
            let mv = u16::from_be_bytes([d[0], d[1]]);
            (Some(por_voltaje(mv)), Some(d[2] & 0x80 != 0))
        }
        // La de nivel y la unificada: porcentaje en el primer byte y estado en
        // el tercero.
        _ => ((d[0] != 0).then_some(d[0].min(100)), carga(d[2])),
    };
    salida.push((id, Suceso::Bateria { porcentaje, cargando }));
}

/// Aproximación por tramos de la descarga de una celda de litio.
fn por_voltaje(mv: u16) -> u8 {
    const TRAMOS: [(u16, u8); 10] = [
        (4186, 100),
        (4067, 90),
        (3989, 80),
        (3922, 70),
        (3859, 60),
        (3811, 50),
        (3778, 40),
        (3751, 30),
        (3717, 20),
        (3671, 10),
    ];
    TRAMOS.iter().find(|t| mv >= t.0).map_or(5, |t| t.1)
}

impl Protocolo for Logitech {
    fn preparar(&mut self, t: &mut dyn Transporte, _diario: &mut Diario) -> Result<(), Fallo> {
        self.cola.clear();
        self.en_vuelo = None;
        self.puestos = Default::default();
        if self.directo() {
            self.puestos[0].conectado = true;
            self.sondear(PROPIO);
        } else {
            self.pedir(Pedido::registro(PROPIO, Para::Nada, PONER_REGISTRO, REG_AVISOS, &AVISOS));
            // Que repita el enlace de cada aparato que ya tenga.
            self.pedir(Pedido::registro(PROPIO, Para::Nada, PONER_REGISTRO, REG_CONEXION, &[0x02]));
        }
        let mut cambios = Cambios::default();
        self.avanzar(t, &mut cambios);
        // El aparato directo ya está; los de un receptor, al enlazarse.
        self.buscar_luces(t, &mut cambios);
        match cambios.notas.pop() {
            Some(n) => Err(Fallo::protocolo(n)),
            None => Ok(()),
        }
    }

    fn zonas_de_color(&self, aparato: u16) -> Vec<String> {
        let n = if self.directo() { 0 } else { usize::from(aparato) };
        self.puestos.get(n).and_then(|p| p.luces.as_ref()).map_or_else(Vec::new, LucesLogitech::zonas)
    }

    fn color(&mut self, t: &mut dyn Transporte, aparato: u16, zona: u8, color: [u8; 3]) -> Result<(), Fallo> {
        let indice = if self.directo() { PROPIO } else { u8::try_from(aparato).unwrap_or(0) };
        let luces = self.puesto(indice).and_then(|p| p.luces.as_mut());
        let Some(luces) = luces else {
            return Err(Fallo::no_soportado("las luces de color de este aparato"));
        };
        for m in luces.color(zona, color)? {
            t.poner(TipoInforme::Salida, LARGO, &m)?;
        }
        self.colores.retain(|c| c.0 != indice || c.1 != zona);
        self.colores.push((indice, zona, color));
        Ok(())
    }

    fn aparatos(&self) -> Vec<InfoAparato> {
        if let Some(i) = &self.interprete {
            let mut aparatos = i.aparatos();
            let p = &self.puestos[0];
            // Por cable, la interfaz de HID++ puede no dar ninguna entrada propia.
            if aparatos.is_empty() {
                let raton = p.indices[F_RESOLUCION].is_some() || p.indices[F_RUEDA].is_some();
                let que = if raton { clase::RATON } else { clase::TECLADO };
                aparatos.push(aparato(&self.datos, 0, que, Capacidades::default()));
            }
            if let Some(a) = aparatos.first_mut() {
                a.capacidades.bateria |= p.bateria;
                let desviados = (0..p.botones.len()).map(|n| boton::GENERICO + 1 + n as u16);
                a.capacidades.botones.extend(desviados);
            }
            return aparatos;
        }
        let puestos = self.puestos.iter().enumerate().skip(1).filter(|p| p.1.conectado);
        let receptor = Receptor::de(self.datos.producto);
        let mut propio = aparato(&self.datos, ID_RECEPTOR, clase::RECEPTOR, Capacidades::default());
        propio.nombre = String::from(receptor.nombre());
        let puestos = puestos
            .map(|(n, p)| {
                let capacidades = Capacidades {
                    botones: (0..p.botones.len()).map(|n| boton::GENERICO + 1 + n as u16).collect(),
                    bateria: p.bateria,
                    ..Capacidades::default()
                };
                let mut a = aparato(&self.datos, n as u16, p.clase, capacidades);
                a.nombre = if p.nombre.is_empty() {
                    format!("aparato Logitech del puesto {}", n)
                } else {
                    String::from_utf8_lossy(&p.nombre).into_owned()
                };
                a
            });
        core::iter::once(propio).chain(puestos).collect()
    }

    fn informe(&mut self, t: &mut dyn Transporte, d: &[u8], ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        match d.first() {
            Some(&(CORTO | LARGO)) => {
                if !self.de_luces(t, d, cambios) {
                    self.hidpp(d, salida, cambios);
                    self.buscar_luces(t, cambios);
                }
            }
            _ => {
                if let Some(i) = &mut self.interprete {
                    i.informe(d, ahora, salida);
                }
            }
        }
        self.avanzar(t, cambios);
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        let del_interprete = self.interprete.as_ref().and_then(Interprete::proximo_plazo);
        [self.en_vuelo.map(|e| e.1), del_interprete].into_iter().flatten().min()
    }

    fn vencer(&mut self, t: &mut dyn Transporte, ahora: Instante, salida: &mut Salida, cambios: &mut Cambios) {
        if let Some(i) = &mut self.interprete {
            i.vencer(ahora, salida);
        }
        if let Some((p, plazo)) = self.en_vuelo
            && ahora >= plazo
        {
            self.en_vuelo = None;
            cambios.notas.push(format!("el puesto {} no contestó (dormido o apagado)", p.puesto));
        }
        self.avanzar(t, cambios);
    }

    fn olvidar(&mut self, salida: &mut Salida) {
        if let Some(i) = &mut self.interprete {
            i.olvidar(salida);
        }
        for n in 0..self.puestos.len() {
            let id = self.id(n as u8);
            self.puestos[n].previo.soltar(id, salida);
        }
    }

    fn detalle(&self) -> String {
        let conectados = self.puestos.iter().filter(|p| p.conectado).count();
        format!("HID++: {} aparatos enlazados, {} pedidos en cola", conectados, self.cola.len())
    }

    fn apagar(&mut self, t: &mut dyn Transporte) {
        // La rueda y los botones vuelven a lo de fábrica; sin esperar.
        self.cola.clear();
        self.en_vuelo = None;
        for n in 0..self.puestos.len() {
            let indice = if n == 0 { PROPIO } else { n as u8 };
            for p in self.devolver(indice, &self.puestos[n]) {
                let _ = Self::escribir(t, &p);
            }
        }
    }

    fn ajustar(&mut self, t: &mut dyn Transporte, aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        let Ajuste::Resolucion(cpp) = ajuste else {
            return self.ajuste_propio(t, aparato, ajuste);
        };
        let indice = if self.directo() { PROPIO } else { u8::try_from(aparato).unwrap_or(0) };
        let funcion = self.puesto(indice).and_then(|p| p.indices[F_RESOLUCION]);
        let Some(funcion) = funcion else {
            return Err(Fallo::no_soportado("cambiar la resolución de este aparato"));
        };
        if cpp == 0 {
            return Err(Fallo::nuevo(Causa::Argumento, "la resolución no puede ser cero"));
        }
        let [a, b] = cpp.to_be_bytes();
        // Sensor 0. Si no la admite, el aparato contesta un error que se anota.
        self.pedir(Pedido::funcion(indice, Para::Nada, funcion, 3, &[0, a, b]));
        self.despachar(t)
    }
}
