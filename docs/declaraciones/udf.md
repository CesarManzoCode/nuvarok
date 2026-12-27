---
id: udf
tipo: declaracion
capa: pieza
codigo: usuario/udf
depende_de: [comun]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# udf

## Qué hace y qué promete
Lee UDF hasta 2.60: particiones físicas, con reserva de paquetes, virtuales
(VAT de 2.00 en adelante) y de metadatos, datos dentro de la ficha, enlaces y
aparatos, con el contrato de sistema de archivos de `comun`. Solo lectura.
La monta [archivos](archivos.md). Fuentes: I-104.

## Se toca libremente
Textos.

## No tocar sin revisar
Ninguna zona protegida todavía.

## Dónde tener más cuidado
Las tablas de reparto y las cadenas de extensiones: un disco dañado no debe dar vueltas sin fin.

## Pruebas
No tiene. Nada de esta pieza se ha compilado ni probado con un aparato.

## Lo que falta
- VAT de UDF 1.50, estrategia 4096, corrientes con nombre y atributos
  extendidos con nombre.
- Bloque lógico distinto del sector del aparato.
- Discos de varias sesiones con comienzo desplazado: no usa `OpcionesMontaje::sesion`.
