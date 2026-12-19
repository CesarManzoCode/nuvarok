---
id: azar
tipo: declaracion
capa: base
codigo: nucleo/src/azar.rs
depende_de: [comun, sinc, cpu, registro]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/azar.rs#chacha20
    huella: ""
    motivo: "Primitiva criptográfica (bloque ChaCha20 de RFC 8439, extracción con borrado hacia adelante y mezcla): un cambio sutil la debilita sin que nada falle a la vista."
---

# azar

Generador aleatorio criptográfico del núcleo. Investigación base:
[I-006](../investigacion/externa/I-006.md) (parte 12: fuente de azar del kernel).

## Qué hace y qué promete

- ChaCha20 de RFC 8439 escrito aquí ([D-011](../decisiones/D-011.md)), sin copiar código.
- Sembrado con `InfoArranque.semilla`, RDSEED (o RDRAND) si existen y variación
  del TSC. Si el cargador no consiguió semilla igual se usa el hardware.
- Borrado hacia adelante: tras cada trozo de hasta 4096 bytes la clave se
  reemplaza con el primer bloque del flujo; la clave vieja se borra de memoria.
- Un estado por CPU (hasta 256 índices): cada CPU deriva su clave del estado
  global con su índice y un contador; la renueva cuando entra entropía nueva,
  tras 4096 peticiones o tras 1 MiB. Cada 64 derivaciones el estado global
  vuelve a mezclar entropía del hardware.
- `agregar_entropia` mezcla datos en el estado global con ChaCha20 como función
  de compresión (la longitud total entra como nonce).
- Seguro desde interrupciones y varias CPU; sin memoria dinámica. Pedir azar
  antes de `iniciar` no falla: se siembra solo con el hardware.
- Al iniciar se comprueba el bloque ChaCha20 contra el vector de prueba del
  RFC 8439 (sección 2.3.2); si no coincide, se registra un error.

### Interfaz (`crate::azar`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&[u8; 32])` | Siembra y hace la autoprueba |
| `llenar(&mut [u8])` | Bytes aleatorios |
| `u64_aleatorio() -> u64` | Un número de 64 bits |
| `agregar_entropia(&[u8])` | Suma entropía nueva |
| `autoprueba() -> bool` | Comprueba la primitiva |

Orden de candados: el de la CPU antes que el global.

## Se toca libremente
Los números de renovación, la forma de reunir entropía del hardware y los
cuerpos de las funciones, mientras se mantenga el borrado hacia adelante y la
independencia entre CPU.

## No tocar sin revisar
- `nucleo/src/azar.rs#chacha20`: `bloque`, `extraer` y `mezclar`. Cambiar
  rondas, constantes, el orden de palabras o el reemplazo de clave rompe la
  compatibilidad con el RFC o la seguridad, y la autoprueba solo cubre `bloque`.

## Dónde tener más cuidado
- Sin entropía de hardware (CPU sin RDSEED/RDRAND) y sin semilla del cargador
  solo queda el TSC, que es débil.
- RDRAND/RDSEED nunca son la única fuente: siempre se mezclan con la semilla.
- No devolver nunca bytes sin pasar por `extraer` (se perdería el borrado hacia adelante).

## Pruebas
Al arrancar, `autoprueba` verifica el bloque de ChaCha20. En la máquina real,
el programa `inicio` pide bloques grandes y comprueba que no se repiten entre
CPU ni entre peticiones.
