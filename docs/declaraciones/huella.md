---
id: huella
tipo: declaracion
capa: pieza
codigo: usuario/huella
depende_de: []
decisiones: [D-011, D-017, D-029, D-031]
errores: []
zonas_protegidas:
  - ruta: usuario/huella/src/comparar.rs#puntuar
    huella: ""
    motivo: "Con su umbral decide si un dedo es el de la cuenta. Aflojarlo deja entrar a otra persona."
---

# huella

La comparación de huellas en el equipo, propia de Nuvarok, para los lectores que solo dan la
imagen. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
- `armado`: junta en una imagen las tiras o líneas de un lector de deslizar, midiendo cuánto
  avanzó el dedo entre una y otra.
- `extraer`: de una imagen (crestas oscuras, unos 500 puntos por pulgada) saca las minucias;
  con menos de 12 la toma se rechaza diciendo por qué.
- `Dedo`: varias tomas (hasta 16) de un dedo; `puntuar` da la mejor de 0 a 1000 contra una toma
  nueva y `coincide` la compara con el umbral (`comparar::UMBRAL`, 250). Tolera que el dedo
  esté corrido o girado hasta unos 45°.
- `serializar` y `leer`: la plantilla guardada; `leer` rechaza lo que no esté entero.
- Todo es aritmética entera y no reserva sin tope con datos del lector.

## Se toca libremente
La forma de calcular, mientras los umbrales se vuelvan a medir.

## No tocar sin revisar
- `comparar.rs#puntuar` y `UMBRAL`: deciden quién entra.
- La forma guardada (versión 1): cambiarla deja sin servir las huellas ya guardadas.

## Dónde tener más cuidado
- Los sensores pequeños dan pocas minucias: es donde más fácil se confunde o se rechaza.
- La imagen se pide a unos 500 puntos por pulgada; un sensor de otra densidad la escala en su
  módulo (`Imagen::ampliar`).

## Pruebas
Ninguna: nada se compiló ni se probó.

## Lo que falta
- Medir cuánto acepta lo ajeno y cuánto rechaza lo propio con huellas reales, por sensor, y
  fijar el umbral con eso. Hoy el umbral no está medido.
- Corregir la deformación de la piel más allá de la tolerancia de cada minucia.
