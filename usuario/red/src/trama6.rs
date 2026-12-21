//! Formatos de IPv6 tal como van por el cable: direcciones y su texto,
//! cabecera fija y cabeceras de extensión (RFC 8200), ICMPv6 (RFC 4443),
//! opciones del descubrimiento de vecinos (RFC 4861, 4191, 8106), MLDv2
//! (RFC 3810) y los mensajes de DHCPv6 (RFC 8415). Como `trama.rs`, son
//! funciones puras sobre bytes: no tocan aparatos ni llamadas, así que las usan
//! igual la pila del servicio y las pruebas de `inicio`, que hacen de la otra
//! punta.
//!
//! Todo número de varios bytes va en orden de red. Lo que no se puede leer
//! devuelve el motivo exacto en un texto (`&'static str`) o, si el RFC exige
//! contestar con un error ICMPv6 (`FalloExt::Parametro`), el código y el puntero
//! que hay que poner en él.

use alloc::string::String;
use alloc::vec::Vec;

use crate::trama::{Ip6, Mac, plegar, suma_palabras};

// --- Direcciones --------------------------------------------------------------------------------

/// Arma una dirección con sus ocho grupos de 16 bits (`ip6([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1])`).
pub const fn ip6(grupos: [u16; 8]) -> Ip6 {
    let mut r = [0u8; 16];
    let mut i = 0;
    while i < 8 {
        r[2 * i] = (grupos[i] >> 8) as u8;
        r[2 * i + 1] = grupos[i] as u8;
        i += 1;
    }
    r
}

/// `::`.
pub const NO_ESPECIFICADA: Ip6 = [0; 16];
/// `::1`.
pub const BUCLE6: Ip6 = ip6([0, 0, 0, 0, 0, 0, 0, 1]);
/// `ff02::1`.
pub const TODOS_NODOS: Ip6 = ip6([0xff02, 0, 0, 0, 0, 0, 0, 1]);
/// `ff02::2`.
pub const TODOS_ROUTERS: Ip6 = ip6([0xff02, 0, 0, 0, 0, 0, 0, 2]);
/// `ff02::16`, adonde van los informes de MLDv2.
pub const MLD_ROUTERS: Ip6 = ip6([0xff02, 0, 0, 0, 0, 0, 0, 0x16]);
/// `ff02::1:2`, los servidores y retransmisores de DHCPv6.
pub const DHCP6_SERVIDORES: Ip6 = ip6([0xff02, 0, 0, 0, 0, 0, 1, 2]);

/// Ámbitos de las direcciones (RFC 4291 2.7, 6724 3.1).
pub mod ambito {
    pub const INTERFAZ: u8 = 1;
    pub const ENLACE: u8 = 2;
    pub const ADMIN: u8 = 4;
    pub const SITIO: u8 = 5;
    pub const ORGANIZACION: u8 = 8;
    pub const GLOBAL: u8 = 14;
}

/// `true` si es `::`.
pub fn es_no_especificada(a: &Ip6) -> bool {
    *a == NO_ESPECIFICADA
}

/// `true` si es de multidifusión (`ff00::/8`).
pub fn es_multicast(a: &Ip6) -> bool {
    a[0] == 0xff
}

/// `true` si es unidifusión de enlace local (`fe80::/10`).
pub fn es_enlace_local(a: &Ip6) -> bool {
    a[0] == 0xfe && a[1] & 0xc0 == 0x80
}

/// `true` si es unidifusión local única (`fc00::/7`, RFC 4193).
pub fn es_unica_local(a: &Ip6) -> bool {
    a[0] & 0xfe == 0xfc
}

/// `true` si es una dirección IPv4 mapeada (`::ffff:0:0/96`).
pub fn es_mapeada_v4(a: &Ip6) -> bool {
    a[..10] == [0; 10] && a[10] == 0xff && a[11] == 0xff
}

/// La dirección `::ffff:a.b.c.d` de una dirección IPv4.
pub fn mapear_v4(v4: &[u8; 4]) -> Ip6 {
    let mut a = [0u8; 16];
    a[10] = 0xff;
    a[11] = 0xff;
    a[12..16].copy_from_slice(v4);
    a
}

/// El ámbito de una dirección (RFC 6724 3.1: el bucle cuenta como de enlace).
pub fn ambito_de(a: &Ip6) -> u8 {
    if es_multicast(a) {
        return a[1] & 0x0f;
    }
    if *a == BUCLE6 || es_enlace_local(a) {
        return ambito::ENLACE;
    }
    if a[0] == 0xfe && a[1] & 0xc0 == 0xc0 {
        return ambito::SITIO;
    }
    ambito::GLOBAL
}

/// La dirección de multidifusión de nodo solicitado de `a` (`ff02::1:ffXX:XXXX`).
pub fn solicitado_de(a: &Ip6) -> Ip6 {
    let mut s = ip6([0xff02, 0, 0, 0, 0, 1, 0xff00, 0]);
    s[13] = a[13];
    s[14] = a[14];
    s[15] = a[15];
    s
}

/// La dirección Ethernet de multidifusión de un grupo IPv6 (RFC 2464 7).
pub fn mac_de_grupo(a: &Ip6) -> Mac {
    [0x33, 0x33, a[12], a[13], a[14], a[15]]
}

/// Cuántos bits iguales tienen al principio dos direcciones.
pub fn prefijo_comun(a: &Ip6, b: &Ip6) -> u32 {
    let mut bits = 0;
    for k in 0..16 {
        let x = a[k] ^ b[k];
        if x == 0 {
            bits += 8;
        } else {
            return bits + x.leading_zeros();
        }
    }
    bits
}

/// `true` si los primeros `bits` bits de las dos direcciones coinciden.
pub fn mismo_prefijo(a: &Ip6, b: &Ip6, bits: u32) -> bool {
    prefijo_comun(a, b) >= bits.min(128)
}

/// La dirección con solo sus primeros `bits` bits (el resto en 0).
pub fn aplicar_prefijo(a: &Ip6, bits: u32) -> Ip6 {
    let mut r = [0u8; 16];
    let bits = bits.min(128) as usize;
    let enteros = bits / 8;
    r[..enteros].copy_from_slice(&a[..enteros]);
    if bits % 8 != 0 {
        r[enteros] = a[enteros] & (0xffu8 << (8 - bits % 8));
    }
    r
}

/// La dirección como texto, en la forma corta de RFC 5952 (`2001:db8::1`,
/// `fe80::1`, `::ffff:10.0.0.1`).
pub fn texto_ip6(a: &Ip6) -> String {
    use core::fmt::Write;
    let mut s = String::new();
    if es_mapeada_v4(a) {
        let _ = write!(s, "::ffff:{}.{}.{}.{}", a[12], a[13], a[14], a[15]);
        return s;
    }
    let g: [u16; 8] = core::array::from_fn(|k| u16::from_be_bytes([a[2 * k], a[2 * k + 1]]));
    // La tirada de ceros más larga (de al menos dos grupos) se abrevia con «::».
    let (mut mejor_ini, mut mejor_len) = (8usize, 0usize);
    let mut k = 0;
    while k < 8 {
        if g[k] == 0 {
            let ini = k;
            while k < 8 && g[k] == 0 {
                k += 1;
            }
            if k - ini > mejor_len {
                mejor_ini = ini;
                mejor_len = k - ini;
            }
        } else {
            k += 1;
        }
    }
    if mejor_len < 2 {
        mejor_ini = 8;
        mejor_len = 0;
    }
    let mut k = 0;
    while k < 8 {
        if k == mejor_ini {
            s.push_str("::");
            k += mejor_len;
            continue;
        }
        if k > 0 && !s.ends_with(':') {
            s.push(':');
        }
        let _ = write!(s, "{:x}", g[k]);
        k += 1;
    }
    s
}

/// Lee una dirección IPv6 en texto (`2001:db8::1`, `::`, `fe80::1`).
pub fn analizar_ip6(texto: &str) -> Option<Ip6> {
    fn grupos(t: &str) -> Option<Vec<u16>> {
        if t.is_empty() {
            return Some(Vec::new());
        }
        let mut v = Vec::new();
        for g in t.split(':') {
            if g.is_empty() || g.len() > 4 {
                return None;
            }
            v.push(u16::from_str_radix(g, 16).ok()?);
        }
        Some(v)
    }
    let (izq, der) = match texto.find("::") {
        Some(p) => {
            let (a, b) = (&texto[..p], &texto[p + 2..]);
            if b.contains("::") {
                return None;
            }
            (grupos(a)?, Some(grupos(b)?))
        }
        None => (grupos(texto)?, None),
    };
    let mut r = [0u16; 8];
    match der {
        Some(der) => {
            if izq.len() + der.len() > 7 {
                return None;
            }
            r[..izq.len()].copy_from_slice(&izq);
            r[8 - der.len()..].copy_from_slice(&der);
        }
        None => {
            if izq.len() != 8 {
                return None;
            }
            r.copy_from_slice(&izq);
        }
    }
    Some(ip6(r))
}

// --- Cabecera fija y cabeceras de extensión ----------------------------------------------------

/// Números de protocolo / «siguiente cabecera».
pub mod proto6 {
    pub const SALTO_A_SALTO: u8 = 0;
    pub const TCP: u8 = 6;
    pub const UDP: u8 = 17;
    pub const ENRUTAMIENTO: u8 = 43;
    pub const FRAGMENTO: u8 = 44;
    pub const ESP: u8 = 50;
    pub const AH: u8 = 51;
    pub const ICMP6: u8 = 58;
    pub const NADA: u8 = 59;
    pub const DESTINO: u8 = 60;
}

/// Largo de la cabecera fija.
pub const LARGO_IPV6: usize = 40;
/// El MTU más chico que debe tener todo enlace IPv6 (RFC 8200 5).
pub const MTU_MINIMO6: usize = 1280;
/// El paquete más largo que se arma para un error ICMPv6 (cabe en el MTU mínimo).
pub const MAX_ERROR_ICMP6: usize = MTU_MINIMO6;

/// Un paquete IPv6 leído.
#[derive(Clone, Copy, Debug)]
pub struct Ipv6<'a> {
    pub origen: Ip6,
    pub destino: Ip6,
    /// El campo «siguiente cabecera» de la cabecera fija.
    pub siguiente: u8,
    pub limite: u8,
    /// Clase de tráfico (DSCP en los 6 bits altos, ECN en los 2 bajos).
    pub clase: u8,
    pub etiqueta: u32,
    /// Todo lo que sigue a la cabecera fija (cabeceras de extensión y carga).
    pub carga: &'a [u8],
}

impl Ipv6<'_> {
    /// Los 2 bits ECN de la clase de tráfico (RFC 3168).
    pub fn ecn(&self) -> u8 {
        self.clase & 3
    }
}

/// Lee la cabecera fija de un paquete IPv6.
pub fn leer_ipv6(datos: &[u8]) -> Result<Ipv6<'_>, &'static str> {
    if datos.len() < LARGO_IPV6 {
        return Err("paquete IPv6 más corto que 40 bytes");
    }
    if datos[0] >> 4 != 6 {
        return Err("la versión del paquete IP no es 6");
    }
    let largo = usize::from(u16::from_be_bytes([datos[4], datos[5]]));
    if LARGO_IPV6 + largo > datos.len() {
        return Err("largo de carga de IPv6 mayor que el paquete");
    }
    if largo == 0 && datos[6] == proto6::SALTO_A_SALTO {
        return Err("jumbograma de IPv6 (no soportado)");
    }
    let mut origen = [0u8; 16];
    let mut destino = [0u8; 16];
    origen.copy_from_slice(&datos[8..24]);
    destino.copy_from_slice(&datos[24..40]);
    Ok(Ipv6 {
        origen,
        destino,
        siguiente: datos[6],
        limite: datos[7],
        clase: (datos[0] << 4) | (datos[1] >> 4),
        etiqueta: (u32::from(datos[1] & 0x0f) << 16) | u32::from(u16::from_be_bytes([datos[2], datos[3]])),
        carga: &datos[LARGO_IPV6..LARGO_IPV6 + largo],
    })
}

/// Arma un paquete IPv6 (cabecera fija y `carga`, que ya trae lo que siga).
pub fn construir_ipv6(origen: &Ip6, destino: &Ip6, siguiente: u8, limite: u8, clase: u8, etiqueta: u32, carga: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(LARGO_IPV6 + carga.len());
    p.push(0x60 | (clase >> 4));
    p.push(((clase & 0x0f) << 4) | ((etiqueta >> 16) as u8 & 0x0f));
    p.extend_from_slice(&(etiqueta as u16).to_be_bytes());
    p.extend_from_slice(&(carga.len() as u16).to_be_bytes());
    p.push(siguiente);
    p.push(limite);
    p.extend_from_slice(origen);
    p.extend_from_slice(destino);
    p.extend_from_slice(carga);
    p
}

/// Arma un fragmento: cabecera fija, cabecera de fragmento (RFC 8200 4.5) y los
/// `datos` que le tocan. `desplazamiento` es en bytes y múltiplo de 8;
/// `siguiente` es el protocolo de lo que se fragmentó.
pub fn construir_fragmento6(
    origen: &Ip6,
    destino: &Ip6,
    siguiente: u8,
    limite: u8,
    clase: u8,
    identificacion: u32,
    desplazamiento: usize,
    mas: bool,
    datos: &[u8],
) -> Vec<u8> {
    let mut carga = Vec::with_capacity(8 + datos.len());
    carga.push(siguiente);
    carga.push(0);
    carga.extend_from_slice(&(((desplazamiento as u16) & 0xfff8) | u16::from(mas)).to_be_bytes());
    carga.extend_from_slice(&identificacion.to_be_bytes());
    carga.extend_from_slice(datos);
    construir_ipv6(origen, destino, proto6::FRAGMENTO, limite, clase, 0, &carga)
}

/// Cuántas cabeceras de extensión se aceptan en un paquete (RFC 8200 4.1 dice
/// que cada una sale a lo más una vez, salvo las de destino, que salen dos).
pub const MAX_EXTENSIONES: usize = 8;
/// Cuántos bytes pueden sumar las cabeceras de extensión.
pub const MAX_BYTES_EXTENSIONES: usize = 2048;

/// Un fragmento visto en la cadena de cabeceras.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoFragmento {
    /// Dónde empieza lo que trae dentro del datagrama, en bytes.
    pub desplazamiento: usize,
    pub mas: bool,
    pub identificacion: u32,
    /// El protocolo de lo que se fragmentó (lo dice la cabecera de fragmento).
    pub siguiente: u8,
}

/// Lo que dice la cadena de cabeceras de un paquete.
#[derive(Clone, Copy, Debug)]
pub struct Extensiones<'a> {
    /// El protocolo de lo que sigue a las cabeceras (o, si hay fragmento, el
    /// que dice la cabecera de fragmento).
    pub protocolo: u8,
    /// Lo que sigue: la carga de ese protocolo, o los datos del fragmento.
    pub datos: &'a [u8],
    pub fragmento: Option<InfoFragmento>,
    /// Hay una opción «alerta de router» (RFC 2711) en la cabecera de salto a salto.
    pub alerta_router: bool,
    /// Dónde está, contado desde el principio del paquete, el campo «siguiente
    /// cabecera» que nombró a `protocolo` (para el puntero de un ICMPv6 de
    /// «problema de parámetro»).
    pub puntero_protocolo: u32,
}

/// Por qué no se pudo seguir la cadena de cabeceras.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FalloExt {
    /// Se descarta sin decir nada.
    Descartar(&'static str),
    /// Se descarta y se contesta un «problema de parámetro» (ICMPv6 tipo 4) con
    /// este código y puntero; `solo_unicast` dice que si el destino era de
    /// multidifusión no se contesta (RFC 8200 4.2, acción 11).
    Parametro { codigo: u8, puntero: u32, solo_unicast: bool },
}

/// Recorre las cabeceras de extensión de `carga` a partir del protocolo
/// `siguiente` (el de la cabecera fija). `base` es el lugar de `carga` dentro del
/// paquete (40 la primera vez), para los punteros.
pub fn recorrer_extensiones<'a>(siguiente: u8, carga: &'a [u8], base: usize) -> Result<Extensiones<'a>, FalloExt> {
    let mut nh = siguiente;
    let mut pos = 0usize;
    let mut cuenta = 0usize;
    let mut destinos = 0usize;
    let mut enrutamiento = false;
    let mut alerta_router = false;
    let mut puntero_nh = 6u32;
    loop {
        match nh {
            proto6::SALTO_A_SALTO | proto6::DESTINO | proto6::ENRUTAMIENTO => {
                cuenta += 1;
                if cuenta > MAX_EXTENSIONES {
                    return Err(FalloExt::Descartar("demasiadas cabeceras de extensión"));
                }
                // La de salto a salto solo puede ser la primera (RFC 8200 4.1).
                if nh == proto6::SALTO_A_SALTO && pos != 0 {
                    return Err(FalloExt::Parametro { codigo: 1, puntero: puntero_nh, solo_unicast: false });
                }
                if nh == proto6::DESTINO {
                    destinos += 1;
                    if destinos > 2 {
                        return Err(FalloExt::Descartar("más de dos cabeceras de opciones de destino"));
                    }
                }
                if nh == proto6::ENRUTAMIENTO {
                    if enrutamiento {
                        return Err(FalloExt::Descartar("dos cabeceras de enrutamiento"));
                    }
                    enrutamiento = true;
                }
                let Some(h) = carga.get(pos..pos + 2) else {
                    return Err(FalloExt::Descartar("cabecera de extensión cortada"));
                };
                let largo = (usize::from(h[1]) + 1) * 8;
                let Some(total) = carga.get(pos..pos + largo) else {
                    return Err(FalloExt::Descartar("cabecera de extensión cortada"));
                };
                if pos + largo > MAX_BYTES_EXTENSIONES {
                    return Err(FalloExt::Descartar("cabeceras de extensión demasiado largas"));
                }
                if nh == proto6::ENRUTAMIENTO {
                    // No se enruta nada aquí: con segmentos por recorrer no hay
                    // qué hacer con la cabecera (RFC 8200 4.4, RFC 5095 para el tipo 0).
                    if total[3] != 0 {
                        return Err(FalloExt::Parametro { codigo: 0, puntero: (base + pos + 2) as u32, solo_unicast: false });
                    }
                } else {
                    let mut k = 2usize;
                    while k < largo {
                        let t = total[k];
                        if t == 0 {
                            k += 1;
                            continue;
                        }
                        let Some(&l) = total.get(k + 1) else {
                            return Err(FalloExt::Descartar("opción de extensión cortada"));
                        };
                        let l = usize::from(l);
                        if k + 2 + l > largo {
                            return Err(FalloExt::Descartar("opción de extensión mal formada"));
                        }
                        match t {
                            1 => {}
                            5 if nh == proto6::SALTO_A_SALTO && l == 2 => alerta_router = true,
                            _ => match t >> 6 {
                                0 => {}
                                1 => return Err(FalloExt::Descartar("opción desconocida que pide descartar el paquete")),
                                2 => return Err(FalloExt::Parametro { codigo: 2, puntero: (base + pos + k) as u32, solo_unicast: false }),
                                _ => return Err(FalloExt::Parametro { codigo: 2, puntero: (base + pos + k) as u32, solo_unicast: true }),
                            },
                        }
                        k += 2 + l;
                    }
                }
                puntero_nh = (base + pos) as u32;
                nh = h[0];
                pos += largo;
            }
            proto6::FRAGMENTO => {
                cuenta += 1;
                if cuenta > MAX_EXTENSIONES {
                    return Err(FalloExt::Descartar("demasiadas cabeceras de extensión"));
                }
                let Some(h) = carga.get(pos..pos + 8) else {
                    return Err(FalloExt::Descartar("cabecera de fragmento cortada"));
                };
                let campo = u16::from_be_bytes([h[2], h[3]]);
                let info = InfoFragmento {
                    desplazamiento: usize::from(campo & 0xfff8),
                    mas: campo & 1 != 0,
                    identificacion: u32::from_be_bytes([h[4], h[5], h[6], h[7]]),
                    siguiente: h[0],
                };
                return Ok(Extensiones {
                    protocolo: h[0],
                    datos: &carga[pos + 8..],
                    fragmento: Some(info),
                    alerta_router,
                    puntero_protocolo: (base + pos) as u32,
                });
            }
            _ => {
                return Ok(Extensiones {
                    protocolo: nh,
                    datos: &carga[pos.min(carga.len())..],
                    fragmento: None,
                    alerta_router,
                    puntero_protocolo: puntero_nh,
                });
            }
        }
    }
}

// --- Sumas con pseudocabecera -----------------------------------------------------------------

/// La suma de la pseudocabecera IPv6 (RFC 8200 8.1) para un mensaje de `largo`
/// bytes del protocolo `proto`.
pub fn suma_pseudo6(origen: &Ip6, destino: &Ip6, proto: u8, largo: usize) -> u32 {
    let mut s = suma_palabras(origen, 0);
    s = suma_palabras(destino, s);
    s = s.wrapping_add((largo >> 16) as u32);
    s = s.wrapping_add((largo & 0xffff) as u32);
    s.wrapping_add(u32::from(proto))
}

/// La suma de comprobación de `datos` con la pseudocabecera.
pub fn comprobacion6(origen: &Ip6, destino: &Ip6, proto: u8, datos: &[u8]) -> u16 {
    plegar(suma_palabras(datos, suma_pseudo6(origen, destino, proto, datos.len())))
}

// --- UDP sobre IPv6 ---------------------------------------------------------------------------

/// Lee un datagrama UDP de IPv6 (la suma es obligatoria: 0 no vale, RFC 8200 8.1).
pub fn leer_udp6<'a>(origen: &Ip6, destino: &Ip6, carga: &'a [u8]) -> Result<crate::trama::Udp<'a>, &'static str> {
    if carga.len() < 8 {
        return Err("UDP más corto que 8 bytes");
    }
    let largo = usize::from(u16::from_be_bytes([carga[4], carga[5]]));
    if largo < 8 || largo > carga.len() {
        return Err("largo de UDP inválido");
    }
    if u16::from_be_bytes([carga[6], carga[7]]) == 0 {
        return Err("UDP sobre IPv6 sin suma de comprobación");
    }
    if comprobacion6(origen, destino, proto6::UDP, &carga[..largo]) != 0 {
        return Err("suma de comprobación de UDP incorrecta");
    }
    Ok(crate::trama::Udp {
        puerto_origen: u16::from_be_bytes([carga[0], carga[1]]),
        puerto_destino: u16::from_be_bytes([carga[2], carga[3]]),
        carga: &carga[8..largo],
    })
}

/// Arma un datagrama UDP de IPv6 con su suma (0 se envía como 0xffff).
pub fn construir_udp6(origen: &Ip6, destino: &Ip6, puerto_origen: u16, puerto_destino: u16, carga: &[u8]) -> Vec<u8> {
    let largo = 8 + carga.len();
    let mut d = Vec::with_capacity(largo);
    d.extend_from_slice(&puerto_origen.to_be_bytes());
    d.extend_from_slice(&puerto_destino.to_be_bytes());
    d.extend_from_slice(&(largo as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(carga);
    let mut suma = comprobacion6(origen, destino, proto6::UDP, &d);
    if suma == 0 {
        suma = 0xffff;
    }
    d[6..8].copy_from_slice(&suma.to_be_bytes());
    d
}

// --- ICMPv6 -------------------------------------------------------------------------------------

/// Tipos de ICMPv6 que la pila usa.
pub mod tipo_icmp6 {
    pub const DESTINO_INALCANZABLE: u8 = 1;
    pub const PAQUETE_GRANDE: u8 = 2;
    pub const TIEMPO_EXCEDIDO: u8 = 3;
    pub const PROBLEMA_PARAMETRO: u8 = 4;
    pub const SOLICITUD_ECO: u8 = 128;
    pub const RESPUESTA_ECO: u8 = 129;
    pub const ESCUCHA_CONSULTA: u8 = 130;
    pub const ESCUCHA_INFORME_V1: u8 = 131;
    pub const ESCUCHA_FIN_V1: u8 = 132;
    pub const SOLICITUD_ROUTER: u8 = 133;
    pub const ANUNCIO_ROUTER: u8 = 134;
    pub const SOLICITUD_VECINO: u8 = 135;
    pub const ANUNCIO_VECINO: u8 = 136;
    pub const REDIRECCION: u8 = 137;
    pub const ESCUCHA_INFORME_V2: u8 = 143;
}

/// Códigos del «destino inalcanzable» de ICMPv6 (tipo 1).
pub mod codigo_inalcanzable6 {
    pub const SIN_RUTA: u8 = 0;
    pub const PROHIBIDO: u8 = 1;
    pub const FUERA_DE_AMBITO: u8 = 2;
    pub const DIRECCION: u8 = 3;
    pub const PUERTO: u8 = 4;
    pub const ORIGEN_RECHAZADO: u8 = 5;
    pub const RUTA_RECHAZADA: u8 = 6;
}

/// Un mensaje ICMPv6 leído.
#[derive(Clone, Copy, Debug)]
pub struct Icmp6<'a> {
    pub tipo: u8,
    pub codigo: u8,
    /// Los 4 bytes después de la suma (identificador y secuencia del eco, el
    /// MTU de «paquete demasiado grande», el puntero del «problema de
    /// parámetro», las banderas de un anuncio de vecino…).
    pub resto: [u8; 4],
    /// Lo que sigue a esos 8 bytes.
    pub carga: &'a [u8],
}

/// Lee un mensaje ICMPv6 y comprueba su suma con la pseudocabecera.
pub fn leer_icmp6<'a>(origen: &Ip6, destino: &Ip6, carga: &'a [u8]) -> Result<Icmp6<'a>, &'static str> {
    if carga.len() < 8 {
        return Err("ICMPv6 más corto que 8 bytes");
    }
    if comprobacion6(origen, destino, proto6::ICMP6, carga) != 0 {
        return Err("suma de comprobación de ICMPv6 incorrecta");
    }
    Ok(Icmp6 { tipo: carga[0], codigo: carga[1], resto: [carga[4], carga[5], carga[6], carga[7]], carga: &carga[8..] })
}

/// Arma un mensaje ICMPv6 con su suma.
pub fn construir_icmp6(origen: &Ip6, destino: &Ip6, tipo: u8, codigo: u8, resto: [u8; 4], carga: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(8 + carga.len());
    m.push(tipo);
    m.push(codigo);
    m.extend_from_slice(&[0, 0]);
    m.extend_from_slice(&resto);
    m.extend_from_slice(carga);
    let suma = comprobacion6(origen, destino, proto6::ICMP6, &m);
    m[2..4].copy_from_slice(&suma.to_be_bytes());
    m
}

// --- Opciones del descubrimiento de vecinos ---------------------------------------------------

/// Tipos de opción de ND.
pub mod opcion_nd {
    pub const ENLACE_ORIGEN: u8 = 1;
    pub const ENLACE_DESTINO: u8 = 2;
    pub const PREFIJO: u8 = 3;
    pub const CABECERA_REDIRIGIDA: u8 = 4;
    pub const MTU: u8 = 5;
    pub const INFO_RUTA: u8 = 24;
    pub const RDNSS: u8 = 25;
    pub const DNSSL: u8 = 31;
}

/// Una opción «información de prefijo» (RFC 4861 4.6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoPrefijo {
    pub prefijo: Ip6,
    pub largo: u8,
    /// Bandera L: el prefijo está en el enlace.
    pub en_enlace: bool,
    /// Bandera A: se puede formar una dirección con él (SLAAC).
    pub autonomo: bool,
    pub valido_s: u32,
    pub preferido_s: u32,
}

/// Una opción «información de ruta» (RFC 4191).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InfoRuta6 {
    pub prefijo: Ip6,
    pub largo: u8,
    /// 1 alta, 0 media, -1 baja.
    pub preferencia: i8,
    pub vigencia_s: u32,
}

/// Lo que traen las opciones de un mensaje de ND.
#[derive(Clone, Debug, Default)]
pub struct OpcionesNd {
    pub enlace_origen: Option<Mac>,
    pub enlace_destino: Option<Mac>,
    pub prefijos: Vec<InfoPrefijo>,
    pub mtu: Option<u32>,
    pub rutas: Vec<InfoRuta6>,
    /// Servidores DNS (RFC 8106) con su vigencia en segundos.
    pub rdnss: Vec<(Ip6, u32)>,
    /// Lista de búsqueda de dominios (DNSSL, RFC 8106) con su vigencia en segundos.
    pub dnssl: Vec<(String, u32)>,
}

/// La preferencia de un router o ruta (RFC 4191): 1 alta, 0 media, -1 baja; `None` para el valor reservado.
pub fn preferencia_de(bits: u8) -> Option<i8> {
    match bits & 3 {
        0 => Some(0),
        1 => Some(1),
        3 => Some(-1),
        _ => None,
    }
}

/// Lee las opciones de ND (RFC 4861 4.6): una con largo 0 invalida el mensaje.
pub fn leer_opciones_nd(mut datos: &[u8]) -> Result<OpcionesNd, &'static str> {
    let mut o = OpcionesNd::default();
    while !datos.is_empty() {
        if datos.len() < 2 {
            return Err("opción de ND cortada");
        }
        let tipo = datos[0];
        let largo = usize::from(datos[1]) * 8;
        if largo == 0 {
            return Err("opción de ND con largo 0");
        }
        let Some(op) = datos.get(..largo) else {
            return Err("opción de ND cortada");
        };
        match tipo {
            opcion_nd::ENLACE_ORIGEN | opcion_nd::ENLACE_DESTINO if largo == 8 => {
                let mut m = [0u8; 6];
                m.copy_from_slice(&op[2..8]);
                if tipo == opcion_nd::ENLACE_ORIGEN {
                    o.enlace_origen = Some(m);
                } else {
                    o.enlace_destino = Some(m);
                }
            }
            opcion_nd::PREFIJO => {
                if largo != 32 {
                    return Err("opción de prefijo de ND con largo distinto de 32");
                }
                let mut prefijo = [0u8; 16];
                prefijo.copy_from_slice(&op[16..32]);
                o.prefijos.push(InfoPrefijo {
                    prefijo,
                    largo: op[2],
                    en_enlace: op[3] & 0x80 != 0,
                    autonomo: op[3] & 0x40 != 0,
                    valido_s: u32::from_be_bytes([op[4], op[5], op[6], op[7]]),
                    preferido_s: u32::from_be_bytes([op[8], op[9], op[10], op[11]]),
                });
            }
            opcion_nd::MTU if largo == 8 => o.mtu = Some(u32::from_be_bytes([op[4], op[5], op[6], op[7]])),
            opcion_nd::INFO_RUTA => {
                // 8, 16 o 24 bytes según cuánto del prefijo trae.
                if largo > 24 || op[2] > 128 {
                    return Err("opción de ruta de ND mal formada");
                }
                let mut prefijo = [0u8; 16];
                prefijo[..largo - 8].copy_from_slice(&op[8..largo]);
                if let Some(preferencia) = preferencia_de(op[3] >> 3) {
                    o.rutas.push(InfoRuta6 {
                        prefijo: aplicar_prefijo(&prefijo, u32::from(op[2])),
                        largo: op[2],
                        preferencia,
                        vigencia_s: u32::from_be_bytes([op[4], op[5], op[6], op[7]]),
                    });
                }
            }
            opcion_nd::RDNSS => {
                if largo < 24 || (largo - 8) % 16 != 0 {
                    return Err("opción RDNSS mal formada");
                }
                let vigencia = u32::from_be_bytes([op[4], op[5], op[6], op[7]]);
                for d in op[8..].chunks_exact(16) {
                    let mut a = [0u8; 16];
                    a.copy_from_slice(d);
                    o.rdnss.push((a, vigencia));
                }
            }
            opcion_nd::DNSSL => {
                if largo < 16 {
                    return Err("opción DNSSL mal formada");
                }
                let vigencia = u32::from_be_bytes([op[4], op[5], op[6], op[7]]);
                for n in crate::trama::leer_nombres_dominio(&op[8..]) {
                    o.dnssl.push((n, vigencia));
                }
            }
            _ => {}
        }
        datos = &datos[largo..];
    }
    Ok(o)
}

/// Una opción de dirección de enlace (tipo 1 o 2).
pub fn opcion_enlace(tipo: u8, mac: &Mac) -> [u8; 8] {
    let mut o = [0u8; 8];
    o[0] = tipo;
    o[1] = 1;
    o[2..8].copy_from_slice(mac);
    o
}

/// Una opción de información de prefijo.
pub fn opcion_prefijo(p: &InfoPrefijo) -> [u8; 32] {
    let mut o = [0u8; 32];
    o[0] = opcion_nd::PREFIJO;
    o[1] = 4;
    o[2] = p.largo;
    o[3] = (u8::from(p.en_enlace) << 7) | (u8::from(p.autonomo) << 6);
    o[4..8].copy_from_slice(&p.valido_s.to_be_bytes());
    o[8..12].copy_from_slice(&p.preferido_s.to_be_bytes());
    o[16..32].copy_from_slice(&p.prefijo);
    o
}

/// Una opción de MTU.
pub fn opcion_mtu(mtu: u32) -> [u8; 8] {
    let mut o = [0u8; 8];
    o[0] = opcion_nd::MTU;
    o[1] = 1;
    o[4..8].copy_from_slice(&mtu.to_be_bytes());
    o
}

/// Una opción RDNSS con los servidores dados.
pub fn opcion_rdnss(vigencia_s: u32, servidores: &[Ip6]) -> Vec<u8> {
    let mut o = Vec::with_capacity(8 + 16 * servidores.len());
    o.push(opcion_nd::RDNSS);
    o.push((1 + 2 * servidores.len()) as u8);
    o.extend_from_slice(&[0, 0]);
    o.extend_from_slice(&vigencia_s.to_be_bytes());
    for s in servidores {
        o.extend_from_slice(s);
    }
    o
}

/// Una opción DNSSL (lista de búsqueda de dominios, RFC 8106 5.2), rellena con ceros hasta un múltiplo de 8.
pub fn opcion_dnssl(vigencia_s: u32, dominios: &[String]) -> Vec<u8> {
    let nombres = crate::trama::escribir_nombres_dominio(dominios);
    let mut o = Vec::with_capacity(8 + nombres.len() + 8);
    o.push(opcion_nd::DNSSL);
    o.push(0);
    o.extend_from_slice(&[0, 0]);
    o.extend_from_slice(&vigencia_s.to_be_bytes());
    o.extend_from_slice(&nombres);
    while o.len() % 8 != 0 {
        o.push(0);
    }
    o[1] = (o.len() / 8) as u8;
    o
}

/// Una opción de información de ruta de 24 bytes (con el prefijo completo).
pub fn opcion_ruta(r: &InfoRuta6) -> [u8; 24] {
    let mut o = [0u8; 24];
    o[0] = opcion_nd::INFO_RUTA;
    o[1] = 3;
    o[2] = r.largo;
    let bits: u8 = match r.preferencia {
        1 => 1,
        -1 => 3,
        _ => 0,
    };
    o[3] = bits << 3;
    o[4..8].copy_from_slice(&r.vigencia_s.to_be_bytes());
    o[8..24].copy_from_slice(&r.prefijo);
    o
}

/// Banderas de un anuncio de vecino (primer byte de `Icmp6::resto`).
pub mod bandera_na {
    pub const ROUTER: u8 = 0x80;
    pub const SOLICITADO: u8 = 0x40;
    pub const SOBRESCRIBIR: u8 = 0x20;
}

/// Banderas de un anuncio de router (segundo byte de `Icmp6::resto`).
pub mod bandera_ra {
    /// Configuración administrada: hay DHCPv6 con direcciones.
    pub const ADMINISTRADA: u8 = 0x80;
    /// Otra configuración: hay DHCPv6 para lo demás (DNS…).
    pub const OTRA: u8 = 0x40;
}

/// El objetivo (primeros 16 bytes de la carga) de una solicitud o un anuncio de vecino.
pub fn objetivo_nd(carga: &[u8]) -> Option<Ip6> {
    let mut t = [0u8; 16];
    t.copy_from_slice(carga.get(..16)?);
    Some(t)
}

// --- MLDv2 --------------------------------------------------------------------------------------

/// Tipos de registro de un informe MLDv2 (RFC 3810 5.2.12).
pub mod registro_mld {
    pub const ES_INCLUYE: u8 = 1;
    pub const ES_EXCLUYE: u8 = 2;
    pub const A_INCLUYE: u8 = 3;
    pub const A_EXCLUYE: u8 = 4;
}

/// La cabecera de salto a salto con la opción de alerta de router que llevan
/// los mensajes MLD (RFC 2711): 8 bytes, `siguiente` = ICMPv6.
pub const SALTO_ALERTA_ROUTER: [u8; 8] = [proto6::ICMP6, 0, 5, 2, 0, 0, 1, 0];

/// Una consulta MLD leída.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsultaMld {
    /// 1 o 2.
    pub version: u8,
    /// Cuánto puede tardar en contestar, en milisegundos.
    pub respuesta_max_ms: u32,
    /// `::` en la consulta general.
    pub grupo: Ip6,
    /// Bandera S de MLDv2 (suprimir el reloj de los routers).
    pub suprimir: bool,
    /// Variable de robustez (MLDv2; 2 si no la trae).
    pub robustez: u8,
    /// Cuántas fuentes nombra (MLDv2).
    pub fuentes: u16,
}

/// Lee una consulta MLD (tipo 130) de un ICMPv6 ya validado: por su largo es
/// MLDv1 (24 bytes) o MLDv2 (28 o más).
pub fn leer_consulta_mld(m: &Icmp6<'_>) -> Result<ConsultaMld, &'static str> {
    if m.carga.len() < 16 {
        return Err("consulta MLD más corta que 24 bytes");
    }
    let codigo = u16::from_be_bytes([m.resto[0], m.resto[1]]);
    let mut grupo = [0u8; 16];
    grupo.copy_from_slice(&m.carga[..16]);
    if m.carga.len() == 16 {
        return Ok(ConsultaMld { version: 1, respuesta_max_ms: u32::from(codigo), grupo, suprimir: false, robustez: 2, fuentes: 0 });
    }
    if m.carga.len() < 20 {
        return Err("consulta MLDv2 cortada");
    }
    // Código de respuesta máximo (RFC 3810 5.1.3): con el bit alto puesto es un
    // número de coma flotante.
    let max = if codigo < 0x8000 {
        u32::from(codigo)
    } else {
        let exp = u32::from((codigo >> 12) & 7);
        let mant = u32::from(codigo & 0x0fff);
        (mant | 0x1000) << (exp + 3)
    };
    let fuentes = u16::from_be_bytes([m.carga[18], m.carga[19]]);
    if m.carga.len() < 20 + 16 * usize::from(fuentes) {
        return Err("consulta MLDv2 con menos fuentes de las que dice");
    }
    Ok(ConsultaMld {
        version: 2,
        respuesta_max_ms: max,
        grupo,
        suprimir: m.carga[16] & 0x08 != 0,
        robustez: (m.carga[16] & 7).max(1),
        fuentes,
    })
}

/// El cuerpo (resto y carga) de un informe MLDv2 con estos registros
/// `(tipo, grupo)`, todos sin fuentes.
pub fn construir_informe_mld2(registros: &[(u8, Ip6)]) -> ([u8; 4], Vec<u8>) {
    let mut cuerpo = Vec::with_capacity(20 * registros.len());
    for (tipo, grupo) in registros {
        cuerpo.push(*tipo);
        cuerpo.push(0);
        cuerpo.extend_from_slice(&0u16.to_be_bytes());
        cuerpo.extend_from_slice(grupo);
    }
    let n = (registros.len() as u16).to_be_bytes();
    ([0, 0, n[0], n[1]], cuerpo)
}

// --- DHCPv6 -------------------------------------------------------------------------------------

/// Los mensajes de DHCPv6 (RFC 8415).
pub mod dhcp6 {
    use alloc::string::String;
    use alloc::vec::Vec;

    use crate::trama::Ip6;

    pub const PUERTO_CLIENTE: u16 = 546;
    pub const PUERTO_SERVIDOR: u16 = 547;

    /// Tipos de mensaje.
    pub mod tipo {
        pub const SOLICIT: u8 = 1;
        pub const ADVERTISE: u8 = 2;
        pub const REQUEST: u8 = 3;
        pub const CONFIRM: u8 = 4;
        pub const RENEW: u8 = 5;
        pub const REBIND: u8 = 6;
        pub const REPLY: u8 = 7;
        pub const RELEASE: u8 = 8;
        pub const DECLINE: u8 = 9;
        pub const RECONFIGURE: u8 = 10;
        pub const INFORMATION_REQUEST: u8 = 11;
    }

    /// Códigos de estado.
    pub mod estado {
        pub const EXITO: u16 = 0;
        pub const FALLO: u16 = 1;
        pub const SIN_DIRECCIONES: u16 = 2;
        pub const SIN_ASOCIACION: u16 = 3;
        pub const NO_EN_ENLACE: u16 = 4;
        pub const USAR_MULTICAST: u16 = 5;
    }

    mod opc {
        pub const CLIENTE: u16 = 1;
        pub const SERVIDOR: u16 = 2;
        pub const IA_NA: u16 = 3;
        pub const IA_DIR: u16 = 5;
        pub const ORO: u16 = 6;
        pub const PREFERENCIA: u16 = 7;
        pub const TRANSCURRIDO: u16 = 8;
        pub const ESTADO: u16 = 13;
        pub const RAPID_COMMIT: u16 = 14;
        pub const DNS: u16 = 23;
        pub const DOMINIOS: u16 = 24;
        pub const IA_PD: u16 = 25;
        pub const IA_PREFIJO: u16 = 26;
        pub const REFRESCO: u16 = 32;
    }

    /// Una dirección de una asociación (IA Address).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct IaDir {
        pub dir: Ip6,
        pub preferida_s: u32,
        pub valida_s: u32,
    }

    /// Una asociación de identidad para direcciones no temporales (IA_NA).
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct IaNa {
        pub iaid: u32,
        pub t1: u32,
        pub t2: u32,
        pub direcciones: Vec<IaDir>,
        pub estado: Option<(u16, String)>,
    }

    /// Un prefijo delegado de una asociación (IA Prefix, RFC 8415 21.22).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct IaPrefijo {
        pub prefijo: Ip6,
        pub largo: u8,
        pub preferida_s: u32,
        pub valida_s: u32,
    }

    /// Una asociación para delegación de prefijos (IA_PD, RFC 8415 21.21).
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct IaPd {
        pub iaid: u32,
        pub t1: u32,
        pub t2: u32,
        pub prefijos: Vec<IaPrefijo>,
        pub estado: Option<(u16, String)>,
    }

    /// Un mensaje DHCPv6.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Mensaje {
        pub tipo: u8,
        /// Identificador de transacción (24 bits).
        pub xid: u32,
        pub cliente_id: Vec<u8>,
        pub servidor_id: Vec<u8>,
        pub ia_na: Vec<IaNa>,
        /// El cliente pide servidores DNS y lista de dominios (opción ORO).
        pub pide_dns: bool,
        pub dns: Vec<Ip6>,
        pub estado: Option<(u16, String)>,
        pub preferencia: Option<u8>,
        /// Tiempo transcurrido en centésimas de segundo.
        pub transcurrido: u16,
        /// Cada cuánto volver a pedir la información (segundos).
        pub refresco: Option<u32>,
        /// La opción «confirmación rápida» (Rapid Commit, RFC 8415 21.14): en un `SOLICIT`
        /// dice que el cliente acepta un `REPLY` directo; en un `REPLY`, que el servidor lo hizo.
        pub rapid_commit: bool,
        /// Asociaciones para delegación de prefijos.
        pub ia_pd: Vec<IaPd>,
        /// Lista de búsqueda de dominios (opción 24).
        pub dominios: Vec<String>,
    }

    fn u16_de(b: &[u8]) -> u16 {
        u16::from_be_bytes([b[0], b[1]])
    }

    fn u32_de(b: &[u8]) -> u32 {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    }

    /// Recorre las opciones `[código u16][largo u16][datos]`.
    fn opciones(mut d: &[u8]) -> Result<Vec<(u16, &[u8])>, &'static str> {
        let mut v = Vec::new();
        while !d.is_empty() {
            if d.len() < 4 {
                return Err("opción de DHCPv6 cortada");
            }
            let largo = usize::from(u16_de(&d[2..4]));
            let Some(datos) = d.get(4..4 + largo) else {
                return Err("opción de DHCPv6 cortada");
            };
            v.push((u16_de(&d[..2]), datos));
            d = &d[4 + largo..];
        }
        Ok(v)
    }

    fn estado_de(d: &[u8]) -> Option<(u16, String)> {
        (d.len() >= 2).then(|| (u16_de(d), String::from_utf8_lossy(&d[2..]).into_owned()))
    }

    /// Lee un mensaje (la carga de un datagrama UDP de los puertos 546 y 547).
    pub fn leer(d: &[u8]) -> Result<Mensaje, &'static str> {
        if d.len() < 4 {
            return Err("DHCPv6 más corto que 4 bytes");
        }
        let mut m = Mensaje { tipo: d[0], xid: u32::from_be_bytes([0, d[1], d[2], d[3]]), ..Mensaje::default() };
        for (codigo, datos) in opciones(&d[4..])? {
            match codigo {
                opc::CLIENTE => m.cliente_id = datos.to_vec(),
                opc::SERVIDOR => m.servidor_id = datos.to_vec(),
                opc::IA_NA => {
                    if datos.len() < 12 {
                        return Err("IA_NA de DHCPv6 cortada");
                    }
                    let mut ia = IaNa { iaid: u32_de(datos), t1: u32_de(&datos[4..]), t2: u32_de(&datos[8..]), ..IaNa::default() };
                    for (c, dd) in opciones(&datos[12..])? {
                        match c {
                            opc::IA_DIR if dd.len() >= 24 => {
                                let mut dir = [0u8; 16];
                                dir.copy_from_slice(&dd[..16]);
                                ia.direcciones.push(IaDir { dir, preferida_s: u32_de(&dd[16..]), valida_s: u32_de(&dd[20..]) });
                            }
                            opc::ESTADO => ia.estado = estado_de(dd),
                            _ => {}
                        }
                    }
                    m.ia_na.push(ia);
                }
                opc::IA_PD => {
                    if datos.len() < 12 {
                        return Err("IA_PD de DHCPv6 cortada");
                    }
                    let mut ia = IaPd { iaid: u32_de(datos), t1: u32_de(&datos[4..]), t2: u32_de(&datos[8..]), ..IaPd::default() };
                    for (c, dd) in opciones(&datos[12..])? {
                        match c {
                            opc::IA_PREFIJO if dd.len() >= 25 => {
                                let mut prefijo = [0u8; 16];
                                prefijo.copy_from_slice(&dd[9..25]);
                                ia.prefijos.push(IaPrefijo { prefijo, largo: dd[8], preferida_s: u32_de(dd), valida_s: u32_de(&dd[4..]) });
                            }
                            opc::ESTADO => ia.estado = estado_de(dd),
                            _ => {}
                        }
                    }
                    m.ia_pd.push(ia);
                }
                opc::RAPID_COMMIT => m.rapid_commit = true,
                opc::DOMINIOS => m.dominios = crate::trama::leer_nombres_dominio(datos),
                opc::ORO => m.pide_dns = datos.chunks_exact(2).any(|c| u16_de(c) == opc::DNS),
                opc::PREFERENCIA if !datos.is_empty() => m.preferencia = Some(datos[0]),
                opc::TRANSCURRIDO if datos.len() >= 2 => m.transcurrido = u16_de(datos),
                opc::ESTADO => m.estado = estado_de(datos),
                opc::DNS => {
                    for a in datos.chunks_exact(16) {
                        let mut dir = [0u8; 16];
                        dir.copy_from_slice(a);
                        m.dns.push(dir);
                    }
                }
                opc::REFRESCO if datos.len() >= 4 => m.refresco = Some(u32_de(datos)),
                _ => {}
            }
        }
        Ok(m)
    }

    fn poner(salida: &mut Vec<u8>, codigo: u16, datos: &[u8]) {
        salida.extend_from_slice(&codigo.to_be_bytes());
        salida.extend_from_slice(&(datos.len() as u16).to_be_bytes());
        salida.extend_from_slice(datos);
    }

    /// Arma un mensaje.
    pub fn construir(m: &Mensaje) -> Vec<u8> {
        let mut b = Vec::with_capacity(96);
        b.push(m.tipo);
        b.extend_from_slice(&m.xid.to_be_bytes()[1..4]);
        if !m.cliente_id.is_empty() {
            poner(&mut b, opc::CLIENTE, &m.cliente_id);
        }
        if !m.servidor_id.is_empty() {
            poner(&mut b, opc::SERVIDOR, &m.servidor_id);
        }
        for ia in &m.ia_na {
            let mut c = Vec::with_capacity(12 + 28 * ia.direcciones.len());
            c.extend_from_slice(&ia.iaid.to_be_bytes());
            c.extend_from_slice(&ia.t1.to_be_bytes());
            c.extend_from_slice(&ia.t2.to_be_bytes());
            for d in &ia.direcciones {
                let mut a = Vec::with_capacity(24);
                a.extend_from_slice(&d.dir);
                a.extend_from_slice(&d.preferida_s.to_be_bytes());
                a.extend_from_slice(&d.valida_s.to_be_bytes());
                poner(&mut c, opc::IA_DIR, &a);
            }
            if let Some((codigo, texto)) = &ia.estado {
                let mut e = codigo.to_be_bytes().to_vec();
                e.extend_from_slice(texto.as_bytes());
                poner(&mut c, opc::ESTADO, &e);
            }
            poner(&mut b, opc::IA_NA, &c);
        }
        for ia in &m.ia_pd {
            let mut c = Vec::with_capacity(12 + 29 * ia.prefijos.len());
            c.extend_from_slice(&ia.iaid.to_be_bytes());
            c.extend_from_slice(&ia.t1.to_be_bytes());
            c.extend_from_slice(&ia.t2.to_be_bytes());
            for p in &ia.prefijos {
                let mut a = Vec::with_capacity(25);
                a.extend_from_slice(&p.preferida_s.to_be_bytes());
                a.extend_from_slice(&p.valida_s.to_be_bytes());
                a.push(p.largo);
                a.extend_from_slice(&p.prefijo);
                poner(&mut c, opc::IA_PREFIJO, &a);
            }
            if let Some((codigo, texto)) = &ia.estado {
                let mut e = codigo.to_be_bytes().to_vec();
                e.extend_from_slice(texto.as_bytes());
                poner(&mut c, opc::ESTADO, &e);
            }
            poner(&mut b, opc::IA_PD, &c);
        }
        if m.rapid_commit {
            poner(&mut b, opc::RAPID_COMMIT, &[]);
        }
        if !m.dominios.is_empty() {
            poner(&mut b, opc::DOMINIOS, &crate::trama::escribir_nombres_dominio(&m.dominios));
        }
        if m.pide_dns {
            let mut o = Vec::with_capacity(4);
            o.extend_from_slice(&opc::DNS.to_be_bytes());
            o.extend_from_slice(&opc::DOMINIOS.to_be_bytes());
            poner(&mut b, opc::ORO, &o);
        }
        if let Some(p) = m.preferencia {
            poner(&mut b, opc::PREFERENCIA, &[p]);
        }
        poner(&mut b, opc::TRANSCURRIDO, &m.transcurrido.to_be_bytes());
        if let Some((codigo, texto)) = &m.estado {
            let mut e = codigo.to_be_bytes().to_vec();
            e.extend_from_slice(texto.as_bytes());
            poner(&mut b, opc::ESTADO, &e);
        }
        if !m.dns.is_empty() {
            let mut d = Vec::with_capacity(16 * m.dns.len());
            for a in &m.dns {
                d.extend_from_slice(a);
            }
            poner(&mut b, opc::DNS, &d);
        }
        if let Some(r) = m.refresco {
            poner(&mut b, opc::REFRESCO, &r.to_be_bytes());
        }
        b
    }
}
