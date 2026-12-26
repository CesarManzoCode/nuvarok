//! Un camino: la cadena de saltos por la que pasan los paquetes de un sentido de
//! un túnel. Cada enrutador guarda, por adaptador de entrada y número de salto,
//! por dónde sale el paquete y con qué número sigue.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use biblioteca::hilo;
use biblioteca::tiempo::monotonico;

use crate::control::pasados_ms;
use crate::dominio::Dominio;
use crate::registros::{SALTO_MINIMO, SALTOS_MAXIMOS, salto, sacar};
use crate::topologia::Ad;

#[derive(Clone, Copy, Debug)]
pub struct Salto {
    pub entrada: Ad,
    pub numero: u16,
    pub salida: Ad,
    pub siguiente: u16,
    /// Búferes con control de flujo.
    pub creditos: u16,
    /// Los que se apartan en el adaptador, sin control de flujo.
    pub sin_control: u16,
    /// El enlace puede dormir con este camino puesto.
    pub ahorro: bool,
}

/// En qué extremos de los saltos se frena al que manda.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Freno {
    /// Nunca: lo que no cabe se pierde (vídeo).
    #[default]
    Ninguno,
    /// En todos menos al salir hacia el destino.
    Interno,
    /// En todos.
    Todo,
}

#[derive(Clone, Debug, Default)]
pub struct Camino {
    pub nombre: &'static str,
    pub saltos: Vec<Salto>,
    pub activo: bool,
    /// Sus números de salto están apartados en los adaptadores.
    apartado: bool,
    pub prioridad: u32,
    pub peso: u32,
    pub freno: Freno,
    /// Al apagarlo, quitar también su control de flujo: el otro extremo pudo
    /// irse con búferes sin devolver.
    pub limpiar: bool,
}

impl Camino {
    pub fn pasa_por(&self, a: Ad) -> bool {
        self.saltos.iter().any(|s| s.entrada == a || s.salida == a)
    }

    pub fn primero(&self) -> u16 {
        self.saltos.first().map_or(0, |s| s.numero)
    }

    pub fn ultimo(&self) -> u16 {
        self.saltos.last().map_or(0, |s| s.siguiente)
    }
}

impl Dominio {
    /// Aparta un camino de `desde` a `hasta`, que empieza en el salto `primero` y
    /// llega con el salto `ultimo`. Por los puertos con los carriles sin unir va
    /// por `carril`. No escribe nada en los enrutadores.
    pub(crate) fn trazar(
        &mut self,
        desde: (Ad, u16),
        hasta: (Ad, u16),
        carril: u8,
        nombre: &'static str,
    ) -> Result<Camino, Fallo> {
        let mut camino = Camino { nombre, apartado: true, ..Camino::default() };
        match self.trazar_en(desde, hasta, carril, &mut camino) {
            Ok(()) => Ok(camino),
            Err(f) => {
                self.soltar_camino(&mut camino);
                Err(f.en(&format!("al trazar el camino {}", nombre)))
            }
        }
    }

    fn trazar_en(&mut self, desde: (Ad, u16), hasta: (Ad, u16), carril: u8, camino: &mut Camino) -> Result<(), Fallo> {
        let paso = self.topo.trayecto(desde.0, hasta.0);
        if paso.is_empty() || !paso.len().is_multiple_of(2) {
            return Err(Fallo::ausente("un paso entre los dos adaptadores"));
        }
        let cuantos = paso.len() / 2;
        let mut numero = desde.1;
        for (n, par) in paso.chunks_exact(2).enumerate() {
            let mut entrada = par[0];
            let x = self.topo.ad(entrada);
            if let Some(otra) = x.pareja.filter(|_| !x.unido && x.carril != carril) {
                entrada.p = otra;
            }
            let mut salida = par[1];
            let y = self.topo.ad(salida);
            if let Some(otra) = y.pareja {
                // Al pasar a un enlace unido se usa siempre su primer carril.
                let cambiar = if y.unido { !self.topo.ad(entrada).unido && y.carril != 0 } else { y.carril != carril };
                if cambiar {
                    salida.p = otra;
                }
            }
            let numero_entrada = self.topo.reservar_entrada(entrada, numero, Some(numero))?;
            let pedido = if n + 1 == cuantos { (hasta.1, Some(hasta.1)) } else { (SALTO_MINIMO, None) };
            let siguiente = match self.topo.reservar_salida(salida, pedido.0, pedido.1) {
                Ok(s) => s,
                Err(f) => {
                    self.topo.soltar_entrada(entrada, numero_entrada);
                    return Err(f);
                }
            };
            camino.saltos.push(Salto {
                entrada,
                numero: numero_entrada,
                salida,
                siguiente,
                creditos: 0,
                sin_control: 0,
                ahorro: false,
            });
            numero = siguiente;
        }
        Ok(())
    }

    pub(crate) fn soltar_camino(&mut self, camino: &mut Camino) {
        if core::mem::take(&mut camino.apartado) {
            for s in &camino.saltos {
                self.topo.soltar_entrada(s.entrada, s.numero);
                self.topo.soltar_salida(s.salida, s.siguiente);
            }
        }
    }

    pub(crate) fn camino_invalido(&self, camino: &Camino) -> bool {
        camino.saltos.iter().any(|s| self.topo.ido(s.entrada.e) || self.topo.ido(s.salida.e))
    }

    /// Escribe el camino en los enrutadores, del final al principio: así nada
    /// entra antes de que tenga por dónde salir.
    pub(crate) fn encender_camino(&mut self, camino: &mut Camino) -> Result<(), Fallo> {
        if camino.activo {
            return Ok(());
        }
        for n in (0..camino.saltos.len()).rev() {
            let s = camino.saltos[n];
            if let Err(f) = self.sumar_creditos(s.entrada, i32::from(s.sin_control)) {
                self.devolver_creditos(&camino.saltos[n + 1..]);
                return Err(f.en(&format!("al apartar los búferes del camino {}", camino.nombre)));
            }
        }
        for n in (0..camino.saltos.len()).rev() {
            let s = camino.saltos[n];
            let _ = self.apagar_salto(s.entrada, s.numero, camino.limpiar);
            let mut v = [
                u32::from(s.siguiente) & salto::SIGUIENTE
                    | u32::from(s.salida.p) << 11 & salto::SALIDA
                    | u32::from(s.creditos) << 17 & salto::CREDITOS
                    | salto::ENCENDIDO,
                camino.peso & salto::PESO | camino.prioridad << 8 & salto::PRIORIDAD,
            ];
            if s.ahorro {
                v[0] |= salto::AHORRO;
            }
            let ultimo = n + 1 == camino.saltos.len();
            if camino.freno != Freno::Ninguno {
                v[1] |= salto::FRENAR_ENTRADA;
                if !ultimo || camino.freno == Freno::Todo {
                    v[1] |= salto::FRENAR_SALIDA;
                }
            }
            if let Err(f) = self.escribir_salto(s.entrada, s.numero, v) {
                self.apagar_saltos(camino.nombre, &camino.saltos[n + 1..], camino.limpiar);
                self.devolver_creditos(&camino.saltos);
                return Err(f.en(&format!("al encender el camino {}", camino.nombre)));
            }
        }
        camino.activo = true;
        Ok(())
    }

    /// Lo contrario, del principio al final. Hace todo lo que puede: puede faltar
    /// un enrutador.
    pub(crate) fn apagar_camino(&mut self, camino: &mut Camino) {
        if core::mem::take(&mut camino.activo) {
            self.apagar_saltos(camino.nombre, &camino.saltos, camino.limpiar);
            self.devolver_creditos(&camino.saltos);
        }
    }

    fn apagar_saltos(&mut self, nombre: &str, saltos: &[Salto], limpiar: bool) {
        for s in saltos {
            match self.apagar_salto(s.entrada, s.numero, limpiar) {
                Err(f) if f.causa != Causa::Ausente => self.avisar(format!(
                    "el camino {} no se apagó en el salto {} del adaptador {}: {}",
                    nombre, s.numero, s.entrada.p, f
                )),
                _ => {}
            }
        }
    }

    fn devolver_creditos(&mut self, saltos: &[Salto]) {
        for s in saltos {
            if let Err(f) = self.sumar_creditos(s.entrada, -i32::from(s.sin_control)) {
                self.anotar(format!("al devolver los búferes del adaptador {}: {}", s.entrada.p, f));
            }
        }
    }

    /// Apaga una entrada de la tabla y espera a que salga lo que tenía dentro.
    pub(crate) fn apagar_salto(&mut self, a: Ad, numero: u16, limpiar: bool) -> Result<(), Fallo> {
        let mut v = self.leer_salto(a, numero)?;
        if v[0] & salto::ENCENDIDO == 0 {
            return Ok(());
        }
        v[0] &= !salto::ENCENDIDO;
        self.escribir_salto(a, numero, v)?;
        let inicio = monotonico();
        loop {
            v = self.leer_salto(a, numero)?;
            if v[1] & salto::PENDIENTE == 0 {
                break;
            }
            if pasados_ms(inicio) >= 500 {
                return Err(Fallo::plazo("el vaciado de un camino"));
            }
            hilo::dormir_ns(15_000);
        }
        if !limpiar {
            return Ok(());
        }
        // En USB4 el freno de entrada lo maneja el propio enrutador.
        if !self.topo.enr(a.e)?.es_usb4() {
            v[1] &= !(salto::FRENAR_ENTRADA | salto::COMPARTIR_ENTRADA);
        }
        v[1] &= !(salto::FRENAR_SALIDA | salto::COMPARTIR_SALIDA);
        self.escribir_salto(a, numero, v)
    }

    /// Sigue un camino ya puesto en los enrutadores. Da el último adaptador, el
    /// salto con que llega y la cadena.
    fn seguir_camino(&mut self, desde: Ad, numero: u16) -> Result<Vec<Salto>, Fallo> {
        let mut saltos = Vec::new();
        let (mut aqui, mut n) = (Some(desde), numero);
        while let Some(entrada) = aqui {
            if saltos.len() >= SALTOS_MAXIMOS {
                return Err(Fallo::protocolo("un camino ya puesto da vueltas"));
            }
            if n > self.topo.ad(entrada).salto_entrada {
                break;
            }
            let v = self.leer_salto(entrada, n)?;
            if v[0] & salto::ENCENDIDO == 0 {
                break;
            }
            let salida = Ad { e: entrada.e, p: sacar(v[0], salto::SALIDA) as u8 };
            let siguiente = sacar(v[0], salto::SIGUIENTE) as u16;
            saltos.push(Salto { entrada, numero: n, salida, siguiente, creditos: 0, sin_control: 0, ahorro: false });
            aqui = self.topo.ad(salida).remoto;
            n = siguiente;
        }
        Ok(saltos)
    }

    /// Reconoce un camino que ya estaba puesto. Con `apartar` sus números de
    /// salto quedan reservados.
    pub(crate) fn descubrir_camino(&mut self, desde: Ad, numero: u16, apartar: bool, nombre: &'static str) -> Result<Camino, Fallo> {
        let saltos = self.seguir_camino(desde, numero)?;
        if saltos.is_empty() {
            return Err(Fallo::ausente(&format!("el camino {}", nombre)));
        }
        if apartar {
            for (n, s) in saltos.iter().enumerate() {
                let entro = self.topo.reservar_entrada(s.entrada, s.numero, Some(s.numero)).map(|_| ());
                let r = entro.and_then(|()| match self.topo.reservar_salida(s.salida, s.siguiente, Some(s.siguiente)) {
                    Ok(_) => Ok(()),
                    Err(f) => {
                        self.topo.soltar_entrada(s.entrada, s.numero);
                        Err(f)
                    }
                });
                if let Err(f) = r {
                    for x in &saltos[..n] {
                        self.topo.soltar_entrada(x.entrada, x.numero);
                        self.topo.soltar_salida(x.salida, x.siguiente);
                    }
                    return Err(f);
                }
            }
        }
        Ok(Camino { nombre, saltos, activo: true, apartado: apartar, ..Camino::default() })
    }

    /// Con qué salto sale de `desde` el camino que llega a `hasta` con el salto
    /// `ultimo`.
    pub(crate) fn origen_de_camino(&mut self, desde: Ad, hasta: Ad, ultimo: u16) -> Result<u16, Fallo> {
        for n in SALTO_MINIMO..=self.topo.ad(desde).salto_entrada {
            let saltos = self.seguir_camino(desde, n)?;
            if saltos.last().is_some_and(|s| s.salida == hasta && s.siguiente == ultimo) {
                return Ok(n);
            }
        }
        Err(Fallo::ausente("un camino de vuelta"))
    }
}
