//! La mezcla: cada salida con flujos abiertos tiene un flujo de su tarjeta
//! en el formato del aparato, y en él se suman los flujos de los clientes,
//! cada uno convertido (bits, canales, frecuencia) y con su volumen.
//!
//! La mezcla va unos 60 ms por delante del DMA. Mientras le queden más de 20,
//! espera a los clientes que van atrasados; por debajo, les pone silencio y lo
//! cuenta como un vacío. La posición que ve cada cliente se anota bloque a
//! bloque: hasta dónde del anillo llega lo que ya se le tomó.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Causa, Fallo as FalloControlador};
use controlador::familias::sonido::{
    Destino, Enlace, EnlaceDigital, FlujoAbierto, Formato, Modo, OrdenCanales, PedidoFlujo, Sentido, TipoPunto,
};
use nv::Error;
use nv::tiempo::{Duracion, Instante};
use sonido::{FRECUENCIAS, FormatoPcm, MAX_BYTES_ESCRITURA, PREDETERMINADA, PROFUNDIDADES};

use crate::conversion::{Convertidor, codificar, ganancia, saturar};
use crate::fallo::Fallo;
use crate::servicio::Servicio;

/// Cuánto va la mezcla por delante del DMA.
const LATENCIA_MS: u64 = 60;
/// Por debajo de esto ya no se espera a un cliente atrasado.
const MINIMO_MS: u64 = 20;
/// Lo que junta un flujo antes de empezar a sonar (o de volver tras un vacío).
const PREPARAR_MS: u64 = 20;
/// Sin nada que sonar este tiempo, el DMA se detiene.
const OCIOSA_MS: u64 = 500;
/// Lo que se guarda de cada cliente sin mezclar.
const COLA_MS: u64 = 200;

pub struct Mezcla {
    pub salida: usize,
    pub tarjeta: usize,
    pub codec: Option<usize>,
    pub punto: u32,
    /// El flujo de la tarjeta y cómo lo recibe el códec.
    pub flujo: u32,
    pub enlace: Enlace,
    /// El formato del aparato.
    pub formato: FormatoPcm,
    /// Los amplificadores sueltos van con ella (es un altavoz).
    pub altavoz: bool,
    adelanto_ms: u64,
    /// Lo que tarda en sonar lo que ya pasó por el aparato.
    margen_us: u64,
    ociosa_desde: Option<Instante>,
    pub corriendo: bool,
}

/// Un flujo de salida de un cliente.
pub struct FlujoSrv {
    pub id: u32,
    /// Clave de la conexión que lo abrió.
    pub dueno: u64,
    /// `PREDETERMINADA` o la salida pedida.
    pub destino: u32,
    /// La salida en la que suena ahora.
    pub salida: usize,
    pub formato: FormatoPcm,
    cola: VecDeque<u8>,
    pub capacidad: usize,
    conversor: Option<Convertidor>,
    pub volumen: u32,
    ganancia: i64,
    pub aceptados: u64,
    pub reproducidos: u64,
    /// (posición absoluta del anillo, bytes del cliente tomados hasta ahí).
    marcas: VecDeque<(u64, u64)>,
    pub vacios: u64,
    arrancado: bool,
    pub drenando: bool,
    /// Por qué dejó de poder sonar; se repite en cada petición hasta cerrarlo.
    pub averia: Option<Fallo>,
}

impl FlujoSrv {
    pub fn nuevo(id: u32, dueno: u64, destino: u32, salida: usize, formato: FormatoPcm) -> FlujoSrv {
        let cuadro = formato.bytes_cuadro();
        let guardar = (u64::from(formato.frecuencia) * COLA_MS / 1000) as usize * cuadro;
        let capacidad = guardar.max(MAX_BYTES_ESCRITURA) / cuadro * cuadro;
        FlujoSrv {
            id,
            dueno,
            destino,
            salida,
            formato,
            cola: VecDeque::with_capacity(capacidad),
            capacidad,
            conversor: None,
            volumen: 100,
            ganancia: ganancia(100),
            aceptados: 0,
            reproducidos: 0,
            marcas: VecDeque::new(),
            vacios: 0,
            arrancado: false,
            drenando: false,
            averia: None,
        }
    }

    fn tomados(&self) -> u64 {
        self.aceptados - self.cola.len() as u64
    }

    pub fn libres(&self) -> usize {
        (self.capacidad - self.cola.len()) / self.formato.bytes_cuadro() * self.formato.bytes_cuadro()
    }

    /// Guarda cuantos cuadros enteros quepan; devuelve los bytes aceptados.
    pub fn escribir(&mut self, datos: &[u8]) -> usize {
        let cuadro = self.formato.bytes_cuadro();
        let n = datos.len().min(self.libres()) / cuadro * cuadro;
        if n > 0 {
            if self.drenando {
                self.drenando = false;
                if let Some(c) = &mut self.conversor {
                    c.seguir();
                }
            }
            self.cola.extend(&datos[..n]);
            self.aceptados += n as u64;
        }
        n
    }

    pub fn fijar_volumen(&mut self, volumen: u32) {
        self.volumen = volumen.min(100);
        self.ganancia = ganancia(self.volumen);
    }

    /// Ya sonó todo lo que se aceptó antes de vaciar.
    pub fn terminado(&self) -> bool {
        self.drenando && self.marcas.is_empty() && self.conversor.as_ref().is_some_and(|c| c.agotado(self.cola.len()))
    }

    /// Pasa a otra mezcla: lo que estaba en el anillo anterior se da por sonado.
    fn cambiar_de_mezcla(&mut self, salida: usize, conversor: Convertidor) {
        self.salida = salida;
        self.conversor = Some(conversor);
        self.marcas.clear();
        self.reproducidos = self.tomados();
        self.arrancado = false;
    }

    fn disponibles(&self) -> usize {
        self.conversor.as_ref().map_or(0, |c| c.disponibles(self.cola.len()))
    }

    /// Tiene con qué entrar a la mezcla.
    fn listo(&self, preparar: usize) -> bool {
        let Some(c) = &self.conversor else { return false };
        if self.drenando {
            return !c.agotado(self.cola.len());
        }
        self.arrancado || self.disponibles() >= preparar
    }
}

/// La primera frecuencia de `FRECUENCIAS` de la máscara que cumple `condicion`.
fn frecuencia_en(mascara: u32, condicion: impl Fn(u32) -> bool) -> Option<u32> {
    FRECUENCIAS.iter().enumerate().find(|&(i, &f)| mascara & (1 << i) != 0 && condicion(f)).map(|(_, &f)| f)
}

/// La frecuencia del aparato para un cliente a `pedida`: la misma si se puede;
/// si no, la siguiente mayor, y si no hay, la mayor de las que haya.
pub fn elegir_frecuencia(mascara: u32, pedida: u32) -> Option<u32> {
    frecuencia_en(mascara, |f| f == pedida)
        .or_else(|| frecuencia_en(mascara, |f| f > pedida))
        .or_else(|| FRECUENCIAS.iter().enumerate().rev().find(|&(i, _)| mascara & (1 << i) != 0).map(|(_, &f)| f))
}

/// La profundidad del aparato: la mayor precisión que acepte.
pub fn elegir_bits(mascara: u32) -> Option<u32> {
    [24u32, 32, 20, 16, 8]
        .into_iter()
        .find(|b| PROFUNDIDADES.iter().position(|p| p == b).is_some_and(|i| mascara & (1 << i) != 0))
}

/// El modo para un cliente de `pedidos` canales: los del flujo si se puede, y
/// si no los que más se acerquen.
pub fn elegir_modo(modos: &[Modo], pedidos: u32) -> Option<Modo> {
    let preferidos = match pedidos {
        0..=2 => [2, 2, 2],
        3..=6 => [6, 2, 2],
        _ => [8, 6, 2],
    };
    preferidos
        .into_iter()
        .find_map(|c| modos.iter().find(|m| m.canales == c && m.frecuencias != 0))
        .or_else(|| modos.iter().filter(|m| m.canales <= pedidos.max(2) && m.frecuencias != 0).max_by_key(|m| m.canales))
        .or_else(|| modos.first())
        .copied()
}

impl Servicio {
    pub fn mezcla_de(&self, salida: usize) -> Option<usize> {
        self.mezclas.iter().position(|m| m.salida == salida)
    }

    /// Lo de `modos` que además admite el enlace entre la tarjeta y el códec.
    pub fn modos_por_el_enlace(&self, ci: usize, codec: Option<usize>, sentido: Sentido, modos: &[Modo]) -> Vec<Modo> {
        let enlace = codec
            .and_then(|k| Some((self.tarjetas.get(ci)?, k)))
            .and_then(|(t, k)| Some(t.mando()?.modos_enlace(t.codecs.get(k)?.as_ref()?.puerto, sentido)))
            .unwrap_or_default();
        if enlace.is_empty() {
            return modos.to_vec();
        }
        modos
            .iter()
            .filter_map(|m| {
                let e = enlace.iter().find(|e| e.canales == m.canales)?;
                let comun = Modo {
                    canales: m.canales,
                    frecuencias: m.frecuencias & e.frecuencias,
                    profundidades: m.profundidades & e.profundidades,
                };
                (comun.frecuencias != 0 && comun.profundidades != 0).then_some(comun)
            })
            .collect()
    }

    /// El formato en el que se abre el aparato de una salida para un cliente
    /// que pide `pedido`.
    fn formato_de_aparato(&self, si: usize, pedido: FormatoPcm) -> Result<FormatoPcm, Fallo> {
        let s = &self.salidas[si];
        let sin = |que: &str| {
            let (canales, frecuencias, profundidades) = s.capacidades();
            Fallo::nuevo(
                Error::NoSoportado,
                format!(
                    "la salida «{}» no tiene {} que sirva (canales {}, frecuencias {:#05x}, profundidades {:#04x}){}{}",
                    s.nombre,
                    que,
                    canales,
                    frecuencias,
                    profundidades,
                    if s.punto.aviso.is_empty() { "" } else { ": " },
                    s.punto.aviso
                ),
            )
        };
        let modos = self.modos_por_el_enlace(s.tarjeta, s.codec, Sentido::Salida, &s.punto.modos);
        let modo = elegir_modo(&modos, pedido.canales).ok_or_else(|| sin("formato"))?;
        let bits = elegir_bits(modo.profundidades).ok_or_else(|| sin("profundidad"))?;
        let tope = s.punto.tope_directo;
        let mascara = modo.frecuencias;
        // Hasta el tope tal como vienen; las más altas, al tope.
        let directa = (tope != 0).then(|| {
            frecuencia_en(mascara, |f| f == pedido.frecuencia && f <= tope).or_else(|| frecuencia_en(mascara, |f| f == tope))
        });
        let frecuencia = directa
            .flatten()
            .or_else(|| elegir_frecuencia(mascara, pedido.frecuencia))
            .ok_or_else(|| sin("frecuencia"))?;
        Ok(FormatoPcm { frecuencia, bits, canales: modo.canales })
    }

    // --- Flujos de tarjeta ----------------------------------------------------------------------

    /// Prepara el punto, arma un flujo detenido en su tarjeta y engancha el
    /// códec. Devuelve el flujo y el volumen que quedó.
    pub fn abrir_en_tarjeta(
        &mut self,
        ci: usize,
        codec: Option<usize>,
        punto: u32,
        volumen: u32,
        silencio: bool,
        sentido: Sentido,
        formato: FormatoPcm,
    ) -> Result<(FlujoAbierto, Option<i32>), Fallo> {
        self.ahorrar(ci, false);
        let db = self.preparar_punto(ci, codec, punto, volumen, silencio).map_err(|f| {
            Fallo::from(f).en(if sentido == Sentido::Salida { "armar la ruta de salida" } else { "armar la ruta de entrada" })
        })?;
        let destino = match codec {
            Some(k) => Destino::Codec(
                self.tarjetas[ci]
                    .codecs
                    .get(k)
                    .and_then(|c| c.as_ref())
                    .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "el códec de ese punto ya no está"))?
                    .puerto,
            ),
            None => Destino::Punto(punto),
        };
        let formato = Formato { frecuencia: formato.frecuencia, bits: formato.bits, canales: formato.canales };
        let pedido = PedidoFlujo { sentido, formato, destino };
        let tarjeta = self.tarjetas[ci]
            .mando_mut()
            .ok_or_else(|| Fallo::nuevo(Error::NoEncontrado, "el controlador de ese punto ya no está"))?;
        let abierto = tarjeta.abrir_flujo(&pedido)?;
        if let Err(f) = self.conectar_punto(ci, codec, punto, &abierto.enlace) {
            if let Some(t) = self.tarjetas[ci].mando_mut() {
                t.cerrar_flujo(abierto.flujo);
            }
            return Err(f.into());
        }
        Ok((abierto, db))
    }

    pub fn conectar_punto(&mut self, ci: usize, codec: Option<usize>, punto: u32, enlace: &Enlace) -> Result<(), FalloControlador> {
        let Some(k) = codec else { return Ok(()) };
        match self.tarjetas.get_mut(ci).and_then(|t| t.codec(k)) {
            Some(c) => c.conectar(punto, enlace),
            None => Err(FalloControlador::ausente("el códec de ese punto")),
        }
    }

    /// Engancha los amplificadores de la tarjeta al flujo de un altavoz.
    pub fn conectar_amplificadores(&mut self, ci: usize, enlace: &Enlace, volumen: u32, silencio: bool) {
        let Some(t) = self.tarjetas.get_mut(ci) else { return };
        let mut fallos = Vec::new();
        for a in t.amplificadores() {
            if let Err(f) = a.preparar(0, volumen, silencio).and_then(|_| a.conectar(0, enlace)) {
                fallos.push(format!("no se pudo encender un amplificador: {}", f));
            }
        }
        for f in fallos {
            self.anotar_fallo(f);
        }
    }

    /// Cierra el flujo de la tarjeta, suelta el códec y, si la tarjeta quedó
    /// sin flujos, le pide que ahorre.
    pub fn cerrar_en_tarjeta(&mut self, ci: usize, codec: Option<usize>, punto: u32, flujo: u32, altavoz: bool) -> Result<(), Fallo> {
        let Some(t) = self.tarjetas.get_mut(ci) else { return Ok(()) };
        if let Some(m) = t.mando_mut() {
            m.cerrar_flujo(flujo);
        }
        let mut errores = Vec::new();
        if let Some(k) = codec
            && let Some(c) = t.codec(k)
            && let Err(f) = c.desconectar(punto)
        {
            errores.push(f);
        }
        if altavoz && !self.mezclas.iter().any(|m| m.tarjeta == ci && m.altavoz) {
            errores.extend(t.amplificadores().filter_map(|a| a.desconectar(0).err()));
        }
        if !self.mezclas.iter().any(|m| m.tarjeta == ci) && !self.capturas.iter().any(|c| c.tarjeta == ci) {
            self.ahorrar(ci, true);
        }
        let mut errores = errores.into_iter();
        match errores.next() {
            Some(primero) => Err(errores.fold(Fallo::from(primero), |a, b| Fallo::nuevo(a.error, format!("{}; {}", a.texto, b.texto)))),
            None => Ok(()),
        }
    }

    /// Le pide a la tarjeta y a sus códecs que ahorren energía, o que dejen de
    /// hacerlo. No saber hacerlo no es un fallo.
    pub fn ahorrar(&mut self, ci: usize, activo: bool) {
        let Some(t) = self.tarjetas.get_mut(ci) else { return };
        if t.ahorrando == activo {
            return;
        }
        t.ahorrando = activo;
        let mut fallos = Vec::new();
        if let Some(m) = t.mando_mut() {
            fallos.extend(m.fijar_ahorro(activo).err());
        }
        for c in t.codecs.iter_mut().flatten() {
            fallos.extend(c.mando().and_then(|m| m.fijar_ahorro(activo).err()));
        }
        let nombre = t.nombre.clone();
        for f in fallos.into_iter().filter(|f| f.causa != Causa::NoSoportado) {
            self.anotar_fallo(format!("{}: ahorro de energía: {}", nombre, f));
        }
    }

    /// La mezcla de la salida `si`, armándola si no la tiene.
    fn asegurar_mezcla(&mut self, si: usize, pedido: FormatoPcm) -> Result<usize, Fallo> {
        if let Some(i) = self.mezcla_de(si) {
            return Ok(i);
        }
        let s = &self.salidas[si];
        let (ci, codec, punto, volumen, silencio, recurso, latencia) =
            (s.tarjeta, s.codec, s.punto.id, s.volumen, s.silencio, s.punto.recurso, s.punto.latencia_us);
        let altavoz = s.punto.tipo == TipoPunto::Altavoz;
        if !s.punto.utilizable {
            return Err(Fallo::nuevo(Error::NoSoportado, format!("la salida «{}» no se puede usar: {}", s.nombre, s.punto.aviso)));
        }
        if let Some(recurso) = recurso
            && let Some(otra) = self.mezclas.iter().find(|m| {
                let o = &self.salidas[m.salida];
                o.tarjeta == ci && o.codec == codec && o.punto.recurso == Some(recurso)
            })
        {
            return Err(Fallo::nuevo(
                Error::Ocupado,
                format!("el conversor {:#04x} de la salida «{}» lo está usando la salida «{}»", recurso, s.nombre, self.salidas[otra.salida].nombre),
            ));
        }
        let formato = self.formato_de_aparato(si, pedido)?;
        let (abierto, db) = self.abrir_en_tarjeta(ci, codec, punto, volumen, silencio, Sentido::Salida, formato)?;
        self.salidas[si].decimas_db = db.or(self.salidas[si].decimas_db);
        if altavoz {
            self.conectar_amplificadores(ci, &abierto.enlace, volumen, silencio);
        }
        self.mezclas.push(Mezcla {
            salida: si,
            tarjeta: ci,
            codec,
            punto,
            flujo: abierto.flujo,
            enlace: abierto.enlace,
            formato,
            altavoz,
            adelanto_ms: LATENCIA_MS.max(u64::from(abierto.adelanto_us) / 1000),
            margen_us: u64::from(latencia) + u64::from(abierto.latencia_us),
            ociosa_desde: None,
            corriendo: false,
        });
        Ok(self.mezclas.len() - 1)
    }

    /// Pone el flujo `fi` en la mezcla de la salida `si`.
    pub fn enganchar(&mut self, fi: usize, si: usize) -> Result<(), Fallo> {
        let pedido = self.flujos[fi].formato;
        let mi = self.asegurar_mezcla(si, pedido)?;
        let dev = self.mezclas[mi].formato;
        let hdmi = self.salidas[si].punto.orden == OrdenCanales::Hdmi;
        let conversor = Convertidor::nuevo(pedido, dev.frecuencia, dev.canales, hdmi);
        self.flujos[fi].cambiar_de_mezcla(si, conversor);
        Ok(())
    }

    /// Detiene la mezcla `mi` y deja libre su conversor.
    pub fn soltar_mezcla(&mut self, mi: usize) -> Result<(), Fallo> {
        let m = self.mezclas.remove(mi);
        self.cerrar_en_tarjeta(m.tarjeta, m.codec, m.punto, m.flujo, m.altavoz).map_err(|f| f.en("cerrar la mezcla"))
    }

    /// Suelta las mezclas en las que ya no queda ningún flujo.
    pub fn soltar_mezclas_vacias(&mut self) -> Result<(), Fallo> {
        let mut resultado = Ok(());
        let mut i = 0;
        while i < self.mezclas.len() {
            let salida = self.mezclas[i].salida;
            if self.flujos.iter().any(|f| f.salida == salida && f.averia.is_none()) {
                i += 1;
            } else {
                resultado = resultado.and(self.soltar_mezcla(i));
            }
        }
        resultado
    }

    /// La mezcla `mi` ya no puede sonar: sus flujos quedan con la causa.
    pub fn averiar_mezcla(&mut self, mi: usize, a: Fallo) {
        let salida = self.mezclas[mi].salida;
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            f.averia = Some(a.clone());
        }
        if let Err(e) = self.soltar_mezcla(mi) {
            self.anotar_fallo(format!("tras una avería: {}", e));
        }
    }

    /// Completa la avería de una mezcla con lo que dice su códec del pin y
    /// del conversor.
    fn averia_con_contexto(&mut self, mi: usize, mut a: FalloControlador) -> Fallo {
        let m = &self.mezclas[mi];
        let (ci, codec, punto) = (m.tarjeta, m.codec, m.punto);
        let etiqueta = match m.enlace.digital {
            EnlaceDigital::Hda { etiqueta } => format!(", etiqueta de flujo {}", etiqueta),
            _ => Default::default(),
        };
        a.texto = format!("{} (salida «{}»{})", a.texto, self.salidas[m.salida].nombre, etiqueta);
        let c = match codec {
            Some(k) => self.tarjetas.get_mut(ci).and_then(|t| t.codec(k)),
            None => None,
        };
        match c {
            Some(c) => c.explicar_averia(punto, a).into(),
            None => a.into(),
        }
    }

    fn averia_de_tarjeta(&mut self, mi: usize, a: FalloControlador) {
        let ci = self.mezclas[mi].tarjeta;
        let a = self.averia_con_contexto(mi, a);
        self.averiar_mezcla(mi, a);
        self.comprobar_presencia(ci);
    }

    /// Avanza la mezcla `mi`: posición de cada flujo, mezcla de lo que falte
    /// hasta la latencia, arranque o parada del DMA.
    pub fn mezclar(&mut self, mi: usize) {
        let m = &mut self.mezclas[mi];
        let Some(tarjeta) = self.tarjetas[m.tarjeta].mando_mut() else { return };
        let pos = match tarjeta.avanzar(m.flujo) {
            Ok(p) => p,
            Err(a) => {
                self.averia_de_tarjeta(mi, a);
                return;
            }
        };
        m.corriendo = pos.corriendo;
        if pos.en_espera {
            return;
        }
        // El volumen que el aparato no tiene se aplica aquí.
        let s = &self.salidas[m.salida];
        let propio = s.punto.volumen_software.then(|| if s.silencio { 0 } else { ganancia(s.volumen) });
        let salida = m.salida;
        let formato = m.formato;
        let cuadro = formato.bytes_cuadro();
        let cuadros_en = |ms: u64| (u64::from(formato.frecuencia) * ms / 1000) as usize;
        let margen = u64::from(formato.frecuencia) * m.margen_us / 1_000_000 * cuadro as u64;
        let preparar = cuadros_en(PREPARAR_MS);
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            while let Some(&(fin, tomados)) = f.marcas.front() {
                if fin + margen > pos.reproducidos {
                    break;
                }
                f.reproducidos = tomados;
                f.marcas.pop_front();
            }
            if f.terminado() {
                f.reproducidos = f.aceptados;
            }
        }
        let pendientes = (pos.escritos.saturating_sub(pos.reproducidos) as usize) / cuadro;
        let mut hacen_falta = cuadros_en(m.adelanto_ms).saturating_sub(pendientes).min(pos.libres / cuadro);
        let mut alguno = false;
        let espera = !pos.corriendo || pendientes >= cuadros_en(MINIMO_MS);
        for f in self.flujos.iter().filter(|f| f.salida == salida && f.averia.is_none()) {
            if !f.listo(preparar) {
                continue;
            }
            alguno = true;
            if espera && !f.drenando {
                hacen_falta = hacen_falta.min(f.disponibles());
            }
        }
        let sonando = alguno || self.flujos.iter().any(|f| f.salida == salida && !f.marcas.is_empty());
        let ahora = Instante::ahora();
        if sonando {
            m.ociosa_desde = None;
        } else {
            let desde = *m.ociosa_desde.get_or_insert(ahora);
            if m.corriendo && ahora.duracion_desde(desde) >= Duracion::desde_ms(OCIOSA_MS) {
                tarjeta.detener(m.flujo);
                m.corriendo = false;
            }
        }
        if !m.corriendo && !alguno {
            return;
        }
        if hacen_falta == 0 {
            return;
        }
        let canales = formato.canales as usize;
        let mut suma = vec![0i64; hacen_falta * canales];
        let mut propias: Vec<i32> = Vec::with_capacity(hacen_falta * canales);
        let escritos = pos.escritos;
        for f in self.flujos.iter_mut().filter(|f| f.salida == salida && f.averia.is_none()) {
            if !f.listo(preparar) {
                continue;
            }
            f.arrancado = true;
            propias.clear();
            let Some(conversor) = &mut f.conversor else { continue };
            let n = conversor.producir(&mut f.cola, hacen_falta, f.drenando, &mut propias);
            for (a, &v) in suma.iter_mut().zip(propias.iter()) {
                *a += (i64::from(v) * f.ganancia) >> 16;
            }
            if n > 0 {
                let tomados = f.aceptados - f.cola.len() as u64;
                f.marcas.push_back((escritos + (n * cuadro) as u64, tomados));
            }
            if n < hacen_falta && !f.drenando {
                f.vacios += 1;
                f.arrancado = false;
            }
        }
        let mut bytes = Vec::with_capacity(hacen_falta * cuadro);
        for v in suma {
            let v = propio.map_or(v, |g| (v * g) >> 16);
            codificar(formato.bits, saturar(v), &mut bytes);
        }
        tarjeta.escribir(m.flujo, &bytes);
        if !m.corriendo {
            match tarjeta.iniciar(m.flujo) {
                Ok(()) => m.corriendo = true,
                Err(a) => self.averia_de_tarjeta(mi, a),
            }
        }
    }

    /// Abre un flujo en la salida pedida (o en la predeterminada).
    pub fn abrir_flujo(&mut self, dueno: u64, destino: u32, formato: FormatoPcm) -> Result<(u32, usize), Fallo> {
        validar(formato)?;
        let si = if destino == PREDETERMINADA {
            self.predeterminada.ok_or_else(|| Fallo::nuevo(Error::NoSoportado, "no hay ninguna salida utilizable"))?
        } else {
            let si = destino as usize;
            if self.salidas.get(si).is_none_or(|s| s.retirada) {
                return Err(Fallo::nuevo(Error::NoEncontrado, format!("no hay salida {}", destino)));
            }
            si
        };
        let id = self.siguiente_flujo;
        self.flujos.push(FlujoSrv::nuevo(id, dueno, destino, si, formato));
        let fi = self.flujos.len() - 1;
        if let Err(f) = self.enganchar(fi, si) {
            self.flujos.pop();
            return Err(f);
        }
        self.siguiente_flujo += 1;
        Ok((id, self.flujos[fi].capacidad))
    }

    /// Cambia a otra salida los flujos que siguen a la predeterminada.
    pub fn seguir_predeterminada(&mut self) {
        let Some(nueva) = self.predeterminada else { return };
        // Primero se sueltan de la anterior (y con ella su conversor, que la
        // nueva puede compartir); después se enganchan. Un flujo averiado en
        // la anterior revive en la nueva.
        let mut mudados = Vec::new();
        for (fi, f) in self.flujos.iter_mut().enumerate() {
            if f.destino == PREDETERMINADA && (f.salida != nueva || f.averia.is_some()) {
                f.salida = usize::MAX;
                f.averia = None;
                mudados.push(fi);
            }
        }
        if let Err(e) = self.soltar_mezclas_vacias() {
            self.anotar_fallo(format!("al cambiar de salida: {}", e));
        }
        for fi in mudados {
            if let Err(e) = self.enganchar(fi, nueva) {
                self.flujos[fi].averia = Some(e.en("cambiar a la salida predeterminada"));
            }
        }
    }
}

/// Un formato que un cliente puede pedir (la conversión hace el resto).
pub fn validar(f: FormatoPcm) -> Result<(), Fallo> {
    if !(4000..=384_000).contains(&f.frecuencia) || ![8, 16, 20, 24, 32].contains(&f.bits) || !(1..=16).contains(&f.canales) {
        return Err(Fallo::nuevo(
            Error::ArgumentoInvalido,
            format!("formato imposible: {} Hz, {} bits, {} canales (de 4 a 384 kHz; 8, 16, 20, 24 o 32 bits; 1 a 16 canales)", f.frecuencia, f.bits, f.canales),
        ));
    }
    Ok(())
}

