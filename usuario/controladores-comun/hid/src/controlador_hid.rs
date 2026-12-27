//! El controlador de un aparato HID: junta un `Transporte` (cómo se le habla)
//! con el `Interprete` (qué dice) y es el `ControladorEntrada` que ve el
//! servicio.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::Instante;
use controlador::familias::Comun;
use controlador::familias::entrada::{
    Ajuste, Cambios, ControladorEntrada, Efecto, InfoAparato, Reanudacion, Salida, Vibracion, clase,
};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo};

use crate::descriptor::{Descriptor, TipoInforme};
use crate::dispositivo::Dispositivo;
use crate::fuerza::Fuerza;
use crate::informe;
use crate::interprete::{Datos, Interprete};
use crate::mapacalor::MapaDeCalor;
use crate::usos::dig;

/// Lo que entregó el transporte al atender un aviso.
#[derive(Default)]
pub struct Llegada {
    /// Informes de entrada enteros, con su byte de número si los hay.
    pub informes: Vec<Vec<u8>>,
    /// El aparato se reinició: hay que volver a prepararlo.
    pub reiniciado: bool,
    /// Lo que haya que mostrar (D-035).
    pub notas: Vec<String>,
}

/// Cómo se habla con un aparato HID. Los informes van enteros: con su byte de
/// número por delante cuando el aparato los numera.
pub trait Transporte: Send {
    fn describir(&self) -> String;
    /// Pide un informe de `largo` bytes como mucho.
    fn pedir(&mut self, tipo: TipoInforme, id: u8, largo: usize) -> Result<Vec<u8>, Fallo>;
    fn poner(&mut self, tipo: TipoInforme, id: u8, datos: &[u8]) -> Result<(), Fallo>;
    /// Empiezan a llegar los informes de entrada; `mayor` es el más largo.
    fn empezar(&mut self, mayor: usize) -> Result<(), Fallo>;
    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Llegada;
    fn proximo_plazo(&self) -> Option<Instante> {
        None
    }
    fn vencer(&mut self, _ahora: Instante) -> Llegada {
        Llegada::default()
    }
    fn ausente(&self) -> bool;
    /// El número de interfaz, donde el aparato las tiene (USB).
    fn interfaz(&self) -> Option<u8> {
        None
    }
    fn suspender(&mut self, despertar: bool) -> Vec<String>;
    fn reanudar(&mut self) -> Result<Reanudacion, Fallo>;
}

pub struct ControladorHid<T: Transporte> {
    transporte: T,
    interprete: Interprete,
    fuerza: Option<Fuerza>,
    diario: Diario,
    despertar: bool,
    /// Las últimas luces pedidas, para volver a ponerlas.
    luces: Vec<(u16, u32)>,
    /// Es la interfaz 0 de un Razer, la que admite su color.
    razer: bool,
    forma_razer: Option<(u8, bool)>,
    /// El último color pedido y a qué aparato.
    color: Option<(u16, [u8; 3])>,
}

impl<T: Transporte + 'static> ControladorHid<T> {
    /// Con el transporte abierto y el descriptor de informes leído, deja el
    /// aparato mandando.
    pub fn arrancar(
        transporte: T,
        descriptor: &[u8],
        datos: Datos,
        mut diario: Diario,
    ) -> Result<Box<dyn ControladorEntrada>, Fallo> {
        diario.anotar(format!("descriptor de informes de {} bytes", descriptor.len()));
        let mut descriptor = Descriptor::analizar(descriptor)?;
        crate::rarezas::corregir(datos.fabricante, &mut descriptor);
        // Un panel de mapas de calor lo calcula todo aquí: otro camino.
        if let Some(mapa) = MapaDeCalor::detectar(&descriptor, &datos) {
            let mayor = descriptor.mayor(TipoInforme::Entrada);
            return Dispositivo::arrancar(Box::new(transporte), mapa, mayor, diario);
        }
        let razer = datos.fabricante == 0x1532 && transporte.interfaz() == Some(0);
        let interprete = Interprete::nuevo(descriptor, datos);
        if !interprete.util() {
            return Err(Fallo::no_soportado("su descriptor no declara ningún aparato de entrada"));
        }
        let fuerza = Fuerza::detectar(&interprete.descriptor);
        let mut c = ControladorHid { transporte, interprete, fuerza, diario, despertar: false, luces: Vec::new(), razer, forma_razer: None, color: None };
        c.preparar();
        let mayor = c.interprete.descriptor.mayor(TipoInforme::Entrada);
        c.transporte.empezar(mayor)?;
        for a in c.aparatos() {
            c.diario.anotar(format!("aparato {}: {} (clase {:#x})", a.id, a.nombre, a.clase));
        }
        Ok(Box::new(c))
    }

    /// El informe de característica que contiene ese campo, como está ahora; en
    /// cero si el aparato no lo dice.
    fn caracteristica(&mut self, id: u8) -> Option<Vec<u8>> {
        let d = &self.interprete.descriptor;
        let vacio = informe::vacio(d, TipoInforme::Caracteristica, id)?;
        match self.transporte.pedir(TipoInforme::Caracteristica, id, vacio.len()) {
            Ok(mut leido) if !leido.is_empty() => {
                leido.resize(vacio.len(), 0);
                Some(leido)
            }
            Ok(_) => Some(vacio),
            Err(f) => {
                self.diario.avisar(format!("no dio la característica {}: {}", id, f));
                Some(vacio)
            }
        }
    }

    /// Los campos de característica con ese uso: (campo, elemento, número de informe).
    fn caracteristicas_con(&self, uso: u32) -> Vec<(usize, u32, u8)> {
        let campos = self.interprete.descriptor.campos.iter().enumerate();
        campos
            .filter(|(_, c)| c.tipo == TipoInforme::Caracteristica)
            .filter_map(|(n, c)| c.elemento(uso).map(|i| (n, i, c.id)))
            .collect()
    }

    /// Escribe unos campos de característica, juntando los del mismo informe.
    fn escribir(&mut self, cambios: &[(usize, u32, i32)]) -> Result<(), Fallo> {
        let mut hechos: Vec<u8> = Vec::new();
        let ids: Vec<u8> = cambios.iter().filter_map(|c| self.interprete.descriptor.campos.get(c.0).map(|c| c.id)).collect();
        for id in ids {
            if hechos.contains(&id) {
                continue;
            }
            hechos.push(id);
            let Some(mut bytes) = self.caracteristica(id) else { continue };
            let d = &self.interprete.descriptor;
            if let Some(cuerpo) = bytes.get_mut(usize::from(d.numerados)..) {
                for &(n, i, v) in cambios {
                    if let Some(campo) = d.campos.get(n).filter(|c| c.id == id) {
                        informe::poner_valor(campo, cuerpo, i, v);
                    }
                }
            }
            self.transporte.poner(TipoInforme::Caracteristica, id, &bytes)?;
        }
        Ok(())
    }

    /// El valor de un campo de característica, preguntando al aparato.
    fn leer(&mut self, uso: u32) -> Option<i32> {
        let (n, i, id) = self.caracteristicas_con(uso).first().copied()?;
        let bytes = self.caracteristica(id)?;
        let d = &self.interprete.descriptor;
        informe::valor(d.campos.get(n)?, bytes.get(usize::from(d.numerados)..)?, i)
    }

    /// Los interruptores de un panel: superficie o botones.
    fn interruptor(&mut self, uso: u32, encendido: bool) -> Result<(), Fallo> {
        let donde = self.caracteristicas_con(uso);
        if donde.is_empty() {
            return Err(Fallo::no_soportado("ese interruptor en este aparato"));
        }
        let cambios: Vec<(usize, u32, i32)> = donde.iter().map(|&(n, i, _)| (n, i, i32::from(encendido))).collect();
        self.escribir(&cambios)
    }

    /// Lo que hay que decirle a un aparato al tomarlo y cada vez que se reinicia.
    /// Lo que falle se anota y se sigue: el aparato funciona en lo que pueda.
    fn preparar(&mut self) {
        let hay = |c: &Interprete, clase_: u32| c.aparatos().iter().any(|a| a.clase & clase_ != 0);
        let (panel, pantalla) = (hay(&self.interprete, clase::PANEL), hay(&self.interprete, clase::PANTALLA));
        if panel || pantalla {
            if let Some(n) = self.leer(dig::MAXIMO) {
                self.interprete.maximo_contactos = n.clamp(0, 32) as u8;
            }
            if panel {
                self.interprete.tipo_panel = self.leer(dig::TIPO_PANEL).and_then(|t| u8::try_from(t).ok());
            }
            // Hay paneles que no mandan nada hasta que se les pide el certificado.
            let _ = self.leer(dig::CERTIFICADO);
            // Modo de entrada: 3 panel de precisión, 2 pantalla (varios contactos).
            let modo = if panel { 3 } else { 2 };
            let cambios: Vec<(usize, u32, i32)> =
                self.caracteristicas_con(dig::MODO).iter().map(|&(n, i, _)| (n, i, modo)).collect();
            if let Err(f) = self.escribir(&cambios) {
                self.diario.avisar(format!("no aceptó el modo de entrada {}: {}", modo, f));
            }
            for uso in [dig::SUPERFICIE, dig::BOTONES] {
                if !self.caracteristicas_con(uso).is_empty()
                    && let Err(f) = self.interruptor(uso, true)
                {
                    self.diario.avisar(format!("no dejó encender la superficie o los botones: {}", f));
                }
            }
        }
        if self.interprete.datos().fabricante == crate::rarezas::WACOM {
            let cambios: Vec<(usize, u32, i32)> =
                self.caracteristicas_con(crate::rarezas::MODO_WACOM).iter().map(|&(n, i, _)| (n, i, 2)).collect();
            if let Err(f) = self.escribir(&cambios) {
                self.diario.avisar(format!("la Wacom no aceptó su modo de datos: {}", f));
            }
        }
        // La rueda fina.
        let finas: Vec<(usize, u32, i32)> = self
            .interprete
            .multiplicadores
            .iter()
            .filter_map(|m| Some((m.campo, m.elemento, self.interprete.descriptor.campos.get(m.campo)?.maximo)))
            .collect();
        if let Err(f) = self.escribir(&finas) {
            self.diario.avisar(format!("no aceptó la rueda de alta resolución: {}", f));
        }
        if let Some(fuerza) = &mut self.fuerza
            && let Err(f) = fuerza.iniciar(&self.interprete.descriptor, &mut self.transporte)
        {
            self.diario.avisar(format!("la fuerza no arrancó: {}", f));
        }
        for (aparato, luces) in self.luces.clone() {
            if let Err(f) = self.luces_a(aparato, luces) {
                self.diario.avisar(format!("no volvieron las luces: {}", f));
            }
        }
    }

    fn luces_a(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        let informes = self.interprete.informes_de_luces(aparato, luces);
        if informes.is_empty() {
            return Err(Fallo::no_soportado("las luces de este aparato"));
        }
        for (id, bytes) in informes {
            self.transporte.poner(TipoInforme::Salida, id, &bytes)?;
        }
        Ok(())
    }

    fn repartir(&mut self, llegada: Llegada, salida: &mut Salida) -> Cambios {
        for nota in &llegada.notas {
            self.diario.anotar(nota.clone());
        }
        if llegada.reiniciado {
            self.interprete.olvidar(salida);
            self.preparar();
        }
        let ahora = Instante::ahora();
        for bytes in &llegada.informes {
            self.interprete.informe(bytes, ahora, salida);
        }
        Cambios { aparatos: false, notas: llegada.notas }
    }

    /// El aparato de fuerza, o el fallo de no tenerla.
    fn fuerza(&mut self) -> Result<(&mut Fuerza, &Descriptor, &mut T), Fallo> {
        match &mut self.fuerza {
            Some(f) => Ok((f, &self.interprete.descriptor, &mut self.transporte)),
            None => Err(Fallo::no_soportado("la fuerza o la vibración en este aparato")),
        }
    }
}

impl<T: Transporte + 'static> Comun for ControladorHid<T> {
    fn describir(&self) -> String {
        let d = &self.interprete.descriptor;
        let mut s = format!(
            "{}\n{} colecciones, {} campos, informes {}numerados",
            self.transporte.describir(),
            d.colecciones.len(),
            d.campos.len(),
            if d.numerados { "" } else { "sin " }
        );
        for a in self.aparatos() {
            let c = &a.capacidades;
            s.push_str(&format!(
                "\naparato {}: clase {:#x}, {} botones, {} ejes, {} contactos, luces {:#x}, efectos {:#x}",
                a.id,
                a.clase,
                c.botones.len(),
                c.ejes.len(),
                c.contactos,
                c.luces,
                c.efectos
            ));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.transporte.ausente()
    }

    fn suspender(&mut self) -> Vec<String> {
        if let Ok((f, d, t)) = self.fuerza() {
            let _ = f.parar_todo(d, t);
        }
        self.transporte.suspender(self.despertar)
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let r = self.transporte.reanudar()?;
        let mut nada = Salida::new();
        self.interprete.olvidar(&mut nada);
        self.preparar();
        if let Some((_, color)) = self.color
            && let Err(e) = crate::luces::color_razer(&mut self.transporte, &mut self.forma_razer, color)
        {
            self.diario.avisar(format!("no repuso el color: {}", e));
        }
        Ok(r)
    }
}

impl<T: Transporte + 'static> ControladorEntrada for ControladorHid<T> {
    fn aparatos(&self) -> Vec<InfoAparato> {
        let mut aparatos = self.interprete.aparatos();
        if let Some(f) = &self.fuerza
            && let Some(a) = aparatos.iter_mut().find(|a| a.clase & (clase::MANDO | clase::VOLANTE | clase::PALANCA) != 0)
        {
            a.capacidades.efectos = f.tipos;
            a.capacidades.ranuras_efecto = f.ranuras;
            a.capacidades.motores = 1;
        }
        aparatos
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete, salida: &mut Salida) -> Cambios {
        let llegada = self.transporte.atender(numero, paquete);
        self.repartir(llegada, salida)
    }

    fn proximo_plazo(&self) -> Option<Instante> {
        [self.interprete.proximo_plazo(), self.transporte.proximo_plazo()].into_iter().flatten().min()
    }

    fn vencer(&mut self, ahora: Instante, salida: &mut Salida) -> Cambios {
        let llegada = self.transporte.vencer(ahora);
        let cambios = self.repartir(llegada, salida);
        self.interprete.vencer(ahora, salida);
        cambios
    }

    fn zonas_de_color(&self, aparato: u16) -> Vec<String> {
        let tiene = self.razer
            && self.interprete.aparatos().iter().any(|a| a.id == aparato && a.clase & (clase::TECLADO | clase::RATON) != 0);
        if tiene { alloc::vec![String::from("aparato")] } else { Vec::new() }
    }

    fn fijar_color(&mut self, aparato: u16, zona: u8, color: [u8; 3]) -> Result<(), Fallo> {
        if zona != 0 || self.zonas_de_color(aparato).is_empty() {
            return Err(Fallo::no_soportado("esa zona de luz en este aparato"));
        }
        crate::luces::color_razer(&mut self.transporte, &mut self.forma_razer, color)?;
        self.color = Some((aparato, color));
        Ok(())
    }

    fn fijar_luces(&mut self, aparato: u16, luces: u32) -> Result<(), Fallo> {
        self.luces_a(aparato, luces)?;
        self.luces.retain(|l| l.0 != aparato);
        self.luces.push((aparato, luces));
        Ok(())
    }

    fn vibrar(&mut self, _aparato: u16, v: &Vibracion) -> Result<(), Fallo> {
        let (f, d, t) = self.fuerza()?;
        f.vibrar(d, t, v.fuerte, v.debil, v.duracion_ms)
    }

    fn cargar_efecto(&mut self, _aparato: u16, efecto: &Efecto, ranura: Option<u16>) -> Result<u16, Fallo> {
        let (f, d, t) = self.fuerza()?;
        f.cargar(d, t, efecto, ranura)
    }

    fn reproducir_efecto(&mut self, _aparato: u16, ranura: u16, veces: u8) -> Result<(), Fallo> {
        let (f, d, t) = self.fuerza()?;
        f.operar(d, t, ranura, veces)
    }

    fn borrar_efecto(&mut self, _aparato: u16, ranura: u16) -> Result<(), Fallo> {
        let (f, d, t) = self.fuerza()?;
        f.borrar(d, t, ranura)
    }

    fn fijar_ganancia(&mut self, _aparato: u16, ganancia: u16) -> Result<(), Fallo> {
        let (f, d, t) = self.fuerza()?;
        f.ganancia(d, t, ganancia)
    }

    fn ajustar(&mut self, _aparato: u16, ajuste: Ajuste) -> Result<(), Fallo> {
        match ajuste {
            Ajuste::Superficie(si) => self.interruptor(dig::SUPERFICIE, si),
            Ajuste::Botones(si) => self.interruptor(dig::BOTONES, si),
            Ajuste::Frecuencia(_) | Ajuste::Resolucion(_) => {
                Err(Fallo::nuevo(Causa::NoSoportado, "HID no define cómo cambiar la frecuencia ni la resolución"))
            }
            _ => Err(Fallo::no_soportado("ese ajuste en un aparato HID corriente")),
        }
    }

    fn permitir_despertar(&mut self, si: bool) -> Result<(), Fallo> {
        self.despertar = si;
        Ok(())
    }
}
