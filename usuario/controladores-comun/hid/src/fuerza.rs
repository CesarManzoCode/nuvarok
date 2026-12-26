//! Efectos de fuerza por PID (*Physical Interface Device* 1.0): volantes,
//! palancas y mandos que declaran la página 0x0F.
//!
//! Cada cosa que se le pide es un informe que se reconoce por el uso de su
//! colección; los campos se buscan por uso y los valores se llevan al rango que
//! declara cada uno.

use alloc::vec::Vec;

use controlador::familias::entrada::{Condicion, Efecto, Forma, efecto as tipo_de_efecto};
use controlador::{Causa, Fallo};

use crate::controlador_hid::Transporte;
use crate::descriptor::{Campo, Descriptor, TipoInforme};
use crate::informe;
use crate::usos::{escritorio, fuerza as u};

/// Los tipos de efecto de la familia y su uso.
const TIPOS: [(u32, u32); 11] = [
    (tipo_de_efecto::CONSTANTE, u::CONSTANTE),
    (tipo_de_efecto::RAMPA, u::RAMPA),
    (tipo_de_efecto::CUADRADA, u::CUADRADA),
    (tipo_de_efecto::SENOIDE, u::SENOIDE),
    (tipo_de_efecto::TRIANGULAR, u::TRIANGULAR),
    (tipo_de_efecto::SIERRA_SUBE, u::SIERRA_SUBE),
    (tipo_de_efecto::SIERRA_BAJA, u::SIERRA_BAJA),
    (tipo_de_efecto::RESORTE, u::RESORTE),
    (tipo_de_efecto::AMORTIGUADOR, u::AMORTIGUADOR),
    (tipo_de_efecto::INERCIA, u::INERCIA),
    (tipo_de_efecto::FRICCION, u::FRICCION),
];

/// Efectos guardados como mucho.
const MAX_RANURAS: u16 = 64;

/// Un informe que se está armando.
struct Armado<'a> {
    d: &'a Descriptor,
    tipo: TipoInforme,
    /// El uso de la colección que lo identifica.
    de: u32,
    id: u8,
    bytes: Vec<u8>,
}

impl<'a> Armado<'a> {
    fn nuevo(d: &'a Descriptor, tipo: TipoInforme, de: u32) -> Result<Armado<'a>, Fallo> {
        let id = d.campos.iter().find(|c| c.tipo == tipo && d.ancestro(c.coleccion, de).is_some()).map(|c| c.id);
        let armado = id.and_then(|id| Some(Armado { d, tipo, de, id, bytes: informe::vacio(d, tipo, id)? }));
        armado.ok_or_else(|| Fallo::no_soportado(&alloc::format!("el informe de fuerza {:#010x} en este aparato", de)))
    }

    /// Los campos de este informe.
    fn campos(&self) -> impl Iterator<Item = &'a Campo> {
        let (d, tipo, de, id) = (self.d, self.tipo, self.de, self.id);
        d.campos.iter().filter(move |c| c.tipo == tipo && c.id == id && d.ancestro(c.coleccion, de).is_some())
    }

    fn escribir(&mut self, c: &Campo, i: u32, valor: u32) {
        let desde = usize::from(self.d.numerados);
        if let Some(cuerpo) = self.bytes.get_mut(desde..) {
            informe::poner(cuerpo, c.inicio.saturating_add(c.bits.saturating_mul(i)), c.bits, valor);
        }
    }

    /// El primer elemento variable con ese uso.
    fn buscar(&self, uso: u32) -> Option<(&'a Campo, u32)> {
        self.campos().filter(|c| c.es_variable()).find_map(|c| c.elemento(uso).map(|i| (c, i)))
    }

    /// Un valor lógico, sin salirse del rango. Si el aparato no tiene ese campo,
    /// no pasa nada: no todos tienen todo.
    fn poner(&mut self, uso: u32, valor: i64) {
        if let Some((c, i)) = self.buscar(uso) {
            let v = valor.clamp(i64::from(c.minimo), i64::from(c.maximo.max(c.minimo))) as i32;
            self.escribir(c, i, v as u32);
        }
    }

    /// El valor nulo (fuera de rango): «sin fin» en un tiempo, «ninguno» en un botón.
    fn anular(&mut self, uso: u32) {
        if let Some((c, i)) = self.buscar(uso) {
            let todo = if c.bits >= 32 { u32::MAX } else { (1u32 << c.bits) - 1 };
            self.escribir(c, i, if c.minimo > 0 { 0 } else { todo });
        }
    }

    /// Un nivel en fracciones de 32767 (con signo) o de `de` en el rango del campo.
    fn nivel(&mut self, uso: u32, v: i64, de: i64) {
        if let Some((c, _)) = self.buscar(uso) {
            let tope = i64::from(c.maximo);
            let v = if c.minimo < 0 { v * tope / de } else { v.abs() * tope / de };
            self.poner(uso, v);
        }
    }

    /// Milisegundos en la unidad del campo.
    fn tiempo(&mut self, uso: u32, ms: u32) {
        let Some((c, _)) = self.buscar(uso) else { return };
        let mut v = i64::from(ms);
        // Segundos (0x1003) con su potencia de diez: -3 ya son milisegundos.
        if c.unidad & 0xffff == 0x1003 && c.exponente > -3 {
            v /= 10i64.pow(u32::from((c.exponente.saturating_add(3)).unsigned_abs().min(9)));
        }
        let fisico = i64::from(c.fisico_maximo) - i64::from(c.fisico_minimo);
        if fisico > 0 {
            v = i64::from(c.minimo) + (v - i64::from(c.fisico_minimo)) * (i64::from(c.maximo) - i64::from(c.minimo)) / fisico;
        }
        self.poner(uso, v);
    }

    /// Elige `uso` en la lista que está dentro de la colección `lista`.
    fn elegir(&mut self, lista: u32, uso: u32) -> bool {
        let d = self.d;
        let hallado = self.campos().find(|c| !c.es_variable() && d.ancestro(c.coleccion, lista).is_some() && c.valor_de(uso).is_some());
        let Some((c, v)) = hallado.and_then(|c| Some((c, c.valor_de(uso)?))) else { return false };
        self.escribir(c, 0, v as u32);
        true
    }

    /// Todos los elementos bajo la colección `dentro`, a `valor` el primero y 0
    /// los demás.
    fn primero_de(&mut self, dentro: u32, valor: impl Fn(&Campo) -> i64) -> bool {
        let d = self.d;
        let Some(c) = self.campos().find(|c| d.ancestro(c.coleccion, dentro).is_some()) else { return false };
        let v = valor(c).clamp(i64::from(c.minimo), i64::from(c.maximo.max(c.minimo))) as i32;
        self.escribir(c, 0, v as u32);
        true
    }

    fn mandar(self, t: &mut dyn Transporte) -> Result<(), Fallo> {
        t.poner(self.tipo, self.id, &self.bytes)
    }
}

/// Lo que se sabe de la fuerza de un aparato.
pub struct Fuerza {
    /// El aparato reparte sus ranuras (hay «crear efecto»).
    del_aparato: bool,
    pub ranuras: u16,
    ocupadas: Vec<u16>,
    /// La ranura que se usa para `vibrar`.
    vibracion: Option<u16>,
    pub tipos: u32,
}

impl Fuerza {
    pub fn detectar(d: &Descriptor) -> Option<Fuerza> {
        let esta = |uso| d.colecciones.iter().any(|c| c.uso == uso);
        if !esta(u::PONER_EFECTO) || !esta(u::OPERAR_EFECTO) {
            return None;
        }
        let mut tipos = 0;
        for c in d.campos.iter().filter(|c| !c.es_variable() && d.ancestro(c.coleccion, u::TIPO).is_some()) {
            for (bit, uso) in TIPOS {
                if c.valor_de(uso).is_some() {
                    tipos |= bit;
                }
            }
        }
        let del_aparato = esta(u::CREAR_BLOQUE) && esta(u::CARGA_DE_BLOQUE);
        Some(Fuerza { del_aparato, ranuras: 0, ocupadas: Vec::new(), vibracion: None, tipos })
    }

    /// Deja el aparato sin efectos, con los motores encendidos y la ganancia al
    /// máximo.
    pub fn iniciar(&mut self, d: &Descriptor, t: &mut dyn Transporte) -> Result<(), Fallo> {
        self.ocupadas.clear();
        self.vibracion = None;
        self.control(d, t, u::REINICIAR)?;
        self.control(d, t, u::MOTORES_SI)?;
        let _ = self.ganancia(d, t, u16::MAX);
        let mut maximo = None;
        if let Some(c) = d.campos.iter().find(|c| c.tipo == TipoInforme::Caracteristica && c.elemento(u::SIMULTANEOS).is_some())
            && let Some(largo) = d.largo(TipoInforme::Caracteristica, c.id)
        {
            let pedido = t.pedir(TipoInforme::Caracteristica, c.id, largo + usize::from(d.numerados))?;
            let cuerpo = pedido.get(usize::from(d.numerados)..).unwrap_or_default();
            maximo = c.elemento(u::SIMULTANEOS).and_then(|i| informe::valor(c, cuerpo, i));
        }
        // Sin el dato, lo que admita el número de ranura.
        let maximo = maximo.or_else(|| {
            d.campos.iter().find_map(|c| c.elemento(u::INDICE).map(|_| c.maximo))
        });
        self.ranuras = maximo.map_or(1, |m| m.clamp(1, i32::from(MAX_RANURAS)) as u16);
        Ok(())
    }

    fn control(&self, d: &Descriptor, t: &mut dyn Transporte, que: u32) -> Result<(), Fallo> {
        let mut a = Armado::nuevo(d, TipoInforme::Salida, u::CONTROL)?;
        if !a.elegir(u::CONTROL, que) {
            return Err(Fallo::no_soportado("ese control de fuerza en este aparato"));
        }
        a.mandar(t)
    }

    pub fn parar_todo(&self, d: &Descriptor, t: &mut dyn Transporte) -> Result<(), Fallo> {
        self.control(d, t, u::PARAR_TODO)
    }

    pub fn ganancia(&self, d: &Descriptor, t: &mut dyn Transporte, ganancia: u16) -> Result<(), Fallo> {
        let mut a = Armado::nuevo(d, TipoInforme::Salida, u::INFORME_GANANCIA)?;
        a.nivel(u::GANANCIA_APARATO, i64::from(ganancia), 65535);
        a.mandar(t)
    }

    /// Una ranura libre para un efecto de ese tipo.
    fn reservar(&mut self, d: &Descriptor, t: &mut dyn Transporte, tipo: u32) -> Result<u16, Fallo> {
        if !self.del_aparato {
            let libre = (1..=self.ranuras).find(|r| !self.ocupadas.contains(r));
            return libre.ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el aparato no tiene más ranuras de efecto"));
        }
        let mut crear = Armado::nuevo(d, TipoInforme::Caracteristica, u::CREAR_BLOQUE)?;
        if !crear.elegir(u::TIPO, tipo) {
            return Err(Fallo::no_soportado("ese tipo de efecto en este aparato"));
        }
        crear.mandar(t)?;
        let carga = Armado::nuevo(d, TipoInforme::Caracteristica, u::CARGA_DE_BLOQUE)?;
        let leido = t.pedir(TipoInforme::Caracteristica, carga.id, carga.bytes.len())?;
        let cuerpo = leido.get(usize::from(d.numerados)..).unwrap_or_default();
        for c in carga.campos().filter(|c| !c.es_variable()) {
            let estado = informe::valor(c, cuerpo, 0);
            if estado.is_some() && estado == c.valor_de(u::CARGA_LLENO) {
                return Err(Fallo::nuevo(Causa::Lleno, "el aparato dice que no le caben más efectos"));
            }
            if c.valor_de(u::CARGA_BIEN).is_some() && estado != c.valor_de(u::CARGA_BIEN) {
                return Err(Fallo::protocolo("el aparato no pudo crear el efecto"));
            }
        }
        let ranura = carga.buscar(u::INDICE).and_then(|(c, i)| informe::valor(c, cuerpo, i));
        ranura
            .and_then(|r| u16::try_from(r).ok())
            .filter(|r| *r != 0)
            .ok_or_else(|| Fallo::protocolo("el aparato no dio número al efecto"))
    }

    /// Guarda `efecto`, nuevo o sobre una ranura ya reservada.
    pub fn cargar(
        &mut self,
        d: &Descriptor,
        t: &mut dyn Transporte,
        efecto: &Efecto,
        ranura: Option<u16>,
    ) -> Result<u16, Fallo> {
        let bit = match efecto.forma {
            Forma::Constante { .. } => tipo_de_efecto::CONSTANTE,
            Forma::Rampa { .. } => tipo_de_efecto::RAMPA,
            Forma::Periodica { onda, .. } => onda,
            Forma::Condicion { tipo, .. } => tipo,
        };
        let Some(&(_, tipo)) = TIPOS.iter().find(|x| x.0 == bit && self.tipos & bit != 0) else {
            return Err(Fallo::no_soportado("ese tipo de efecto en este aparato"));
        };
        let ranura = match ranura {
            Some(r) if self.ocupadas.contains(&r) => r,
            Some(_) => return Err(Fallo::nuevo(Causa::Argumento, "esa ranura de efecto no está reservada")),
            None => {
                let r = self.reservar(d, t, tipo)?;
                if self.ocupadas.len() >= usize::from(MAX_RANURAS) {
                    return Err(Fallo::nuevo(Causa::Lleno, "demasiados efectos guardados"));
                }
                self.ocupadas.push(r);
                r
            }
        };

        let mut a = Armado::nuevo(d, TipoInforme::Salida, u::PONER_EFECTO)?;
        a.poner(u::INDICE, i64::from(ranura));
        a.elegir(u::TIPO, tipo);
        if efecto.duracion_ms == 0 {
            a.anular(u::DURACION);
        } else {
            a.tiempo(u::DURACION, u32::from(efecto.duracion_ms));
        }
        a.tiempo(u::ESPERA_INICIAL, u32::from(efecto.retardo_ms));
        a.tiempo(u::MUESTREO, 0);
        a.nivel(u::GANANCIA, 1, 1);
        a.anular(u::DISPARADOR);
        a.anular(u::REPETICION_DISPARADOR);
        // La dirección: un ángulo si el aparato la admite; si no, todos sus ejes.
        let direccion = u32::from(efecto.direccion % 36000);
        let angulo = |c: &Campo| i64::from(c.minimo) + i64::from(direccion) * (i64::from(c.maximo) - i64::from(c.minimo)) / 36000;
        if a.primero_de(u::DIRECCION, angulo) {
            a.poner(u::CON_DIRECCION, 1);
        }
        for eje in [escritorio::X, escritorio::Y] {
            a.poner(eje, 1);
        }
        a.mandar(t)?;

        self.parametros(d, t, ranura, efecto)?;
        Ok(ranura)
    }

    fn parametros(&self, d: &Descriptor, t: &mut dyn Transporte, ranura: u16, efecto: &Efecto) -> Result<(), Fallo> {
        let nuevo = |uso| bloque(d, uso, ranura);
        match efecto.forma {
            Forma::Constante { nivel } => {
                let mut a = nuevo(u::PONER_CONSTANTE)?;
                a.nivel(u::MAGNITUD, i64::from(nivel), 32767);
                a.mandar(t)?;
            }
            Forma::Rampa { inicio, fin } => {
                let mut a = nuevo(u::PONER_RAMPA)?;
                a.nivel(u::RAMPA_INICIO, i64::from(inicio), 32767);
                a.nivel(u::RAMPA_FIN, i64::from(fin), 32767);
                a.mandar(t)?;
            }
            Forma::Periodica { magnitud, desplazamiento, fase, periodo_ms, .. } => {
                let mut a = nuevo(u::PONER_PERIODICA)?;
                a.nivel(u::MAGNITUD, i64::from(magnitud), 32767);
                a.nivel(u::DESVIO, i64::from(desplazamiento), 32767);
                if let Some((c, _)) = a.buscar(u::FASE) {
                    a.poner(u::FASE, i64::from(fase % 36000) * i64::from(c.maximo) / 36000);
                }
                a.tiempo(u::PERIODO, u32::from(periodo_ms));
                a.mandar(t)?;
            }
            Forma::Condicion { ejes, .. } => {
                for (n, c) in ejes.iter().enumerate() {
                    let mut a = nuevo(u::PONER_CONDICION)?;
                    a.poner(u::DESPLAZAMIENTO_BLOQUE, n as i64);
                    condicion(&mut a, c);
                    a.mandar(t)?;
                }
            }
        }
        // La envolvente no vale en las condiciones.
        let e = efecto.envolvente;
        let hay = e != Default::default();
        if hay && !matches!(efecto.forma, Forma::Condicion { .. }) {
            let mut a = nuevo(u::PONER_ENVOLVENTE)?;
            a.nivel(u::ATAQUE_NIVEL, i64::from(e.ataque_nivel), 32767);
            a.nivel(u::CAIDA_NIVEL, i64::from(e.caida_nivel), 32767);
            a.tiempo(u::ATAQUE_TIEMPO, u32::from(e.ataque_ms));
            a.tiempo(u::CAIDA_TIEMPO, u32::from(e.caida_ms));
            a.mandar(t)?;
        }
        Ok(())
    }

    /// Lo repite `veces`; 0 lo para.
    pub fn operar(&self, d: &Descriptor, t: &mut dyn Transporte, ranura: u16, veces: u8) -> Result<(), Fallo> {
        if !self.ocupadas.contains(&ranura) {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay un efecto en esa ranura"));
        }
        let mut a = Armado::nuevo(d, TipoInforme::Salida, u::OPERAR_EFECTO)?;
        a.poner(u::INDICE, i64::from(ranura));
        let operacion = if veces == 0 { u::OP_PARAR } else { u::OP_EMPEZAR };
        if !a.elegir(u::OPERAR_EFECTO, operacion) {
            return Err(Fallo::protocolo("el informe de operar efectos no tiene la operación"));
        }
        a.poner(u::REPETICIONES, i64::from(veces));
        a.mandar(t)
    }

    pub fn borrar(&mut self, d: &Descriptor, t: &mut dyn Transporte, ranura: u16) -> Result<(), Fallo> {
        if !self.ocupadas.contains(&ranura) {
            return Err(Fallo::nuevo(Causa::Argumento, "no hay un efecto en esa ranura"));
        }
        let _ = self.operar(d, t, ranura, 0);
        // Sin informe para liberarla, la ranura simplemente se vuelve a escribir.
        if let Ok(mut a) = Armado::nuevo(d, TipoInforme::Salida, u::LIBERAR_BLOQUE) {
            a.poner(u::INDICE, i64::from(ranura));
            a.mandar(t)?;
        }
        self.ocupadas.retain(|r| *r != ranura);
        if self.vibracion == Some(ranura) {
            self.vibracion = None;
        }
        Ok(())
    }

    /// La vibración simple, como una onda rápida del nivel del motor más fuerte.
    pub fn vibrar(&mut self, d: &Descriptor, t: &mut dyn Transporte, fuerte: u16, debil: u16, ms: u32) -> Result<(), Fallo> {
        let nivel = fuerte.max(debil);
        if nivel == 0 {
            return match self.vibracion {
                Some(r) => self.operar(d, t, r, 0),
                None => Ok(()),
            };
        }
        let (es_onda, forma) = if self.tipos & tipo_de_efecto::SENOIDE != 0 {
            let magnitud = (nivel / 2) as i16;
            let periodo_ms = if fuerte >= debil { 80 } else { 30 };
            let onda = tipo_de_efecto::SENOIDE;
            (true, Forma::Periodica { onda, magnitud, desplazamiento: 0, fase: 0, periodo_ms })
        } else {
            (false, Forma::Constante { nivel: (nivel / 2) as i16 })
        };
        let efecto = Efecto {
            forma,
            direccion: if es_onda { 0 } else { 9000 },
            duracion_ms: ms.min(u32::from(u16::MAX - 1)) as u16,
            retardo_ms: 0,
            envolvente: Default::default(),
        };
        let ranura = self.cargar(d, t, &efecto, self.vibracion)?;
        self.vibracion = Some(ranura);
        self.operar(d, t, ranura, 1)
    }
}

/// Un informe de parámetros de la ranura `ranura`.
fn bloque(d: &Descriptor, uso: u32, ranura: u16) -> Result<Armado<'_>, Fallo> {
    let mut a = Armado::nuevo(d, TipoInforme::Salida, uso)?;
    a.poner(u::INDICE, i64::from(ranura));
    Ok(a)
}

fn condicion(a: &mut Armado<'_>, c: &Condicion) {
    a.nivel(u::CENTRO, i64::from(c.centro), 32767);
    a.nivel(u::COEF_POSITIVO, i64::from(c.coef_positivo), 32767);
    a.nivel(u::COEF_NEGATIVO, i64::from(c.coef_negativo), 32767);
    a.nivel(u::TOPE_POSITIVO, i64::from(c.tope_positivo), 65535);
    a.nivel(u::TOPE_NEGATIVO, i64::from(c.tope_negativo), 65535);
    a.nivel(u::ZONA_MUERTA, i64::from(c.zona_muerta), 65535);
}
