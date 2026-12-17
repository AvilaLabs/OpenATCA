--  The reader of OAF1 frames (SPEC DIS-1, DIS-2) with its own parser. A frame with a wrong
--  magic, an unknown kind, a nonzero reserved field, a length above 4 MiB or a wrong CRC is
--  never passed on: the reader discards one byte, scans for the next magic and counts the bytes
--  discarded.
--

with Dis_Types; use Dis_Types;

--  REQ: OA-DIS-030
--  REQ: OA-DIS-025
package Dis_Frames
  with SPARK_Mode
is
   Header_Len  : constant := 36;
   Trailer_Len : constant := 4;
   Max_Payload : constant := 4 * 1024 * 1024;

   Buf_Size   : constant := 8 * 1024 * 1024;
   Chunk_Size : constant := 65_536;

   Buf   : Byte_Array (0 .. Buf_Size - 1) := [others => 0];
   Start : Natural range 0 .. Buf_Size := 0;   --  first unread byte
   Fill  : Natural range 0 .. Buf_Size := 0;   --  end of the bytes read

   Kind_Message : constant := 1;

   --  The length of the frame Next_Frame found, header and trailer included.
   Cur_Total : Natural range 0 .. Max_Payload + Header_Len + Trailer_Len := 0;

   type Frame_Status is (Need_Data, Frame_Ready);

   --  Finds the next good frame at Start, discarding bytes in front of it. When a frame is
   --  ready, Kind and its payload (Payload_First, Payload_Len) are in Buf and Start is at the
   --  frame's first byte; it stays there until the frame is accepted or discarded.
   procedure Next_Frame
     (Status        : out Frame_Status;
      Kind          : out Natural;
      Payload_First : out Natural;
      Payload_Len   : out Natural)
   with Pre  => Start <= Fill,
        Post => Start <= Fill and then (if Status = Frame_Ready then
                   Payload_First = Start + Header_Len
                   and then Payload_Len <= Max_Payload
                   and then Payload_First + Payload_Len + Trailer_Len <= Fill
                   and then Cur_Total = Header_Len + Payload_Len + Trailer_Len
                   and then Start + Cur_Total <= Fill)
                and then (if Status = Need_Data then
                            Fill - Start < Header_Len + Max_Payload + Trailer_Len);

   --  The ready frame is used: move past it and count it.
   procedure Accept_Frame
   with Pre => Start + Cur_Total <= Fill, Post => Start <= Fill;

   --  The ready frame is not a frame after all (DIS-2): discard one byte of it.
   procedure Discard_One
   with Pre => Start < Fill, Post => Start <= Fill;

   --  Move the unread bytes to the front of the buffer.
   procedure Compact
   with Pre  => Start <= Fill,
        Post => Start = 0 and then Fill = Fill'Old - Start'Old;

   --  Free space after the bytes read.
   function Space return Natural is (Buf_Size - Fill);

   --  The bytes read from the input are now in Buf (Fill - Got + 1 .. Fill).
   procedure Note_Read (Got : Natural)
   with Pre => Got <= Buf_Size - Fill, Post => Fill = Fill'Old + Got and then Start = Start'Old;

   --  The input has ended: what is left is not a frame and is counted discarded.
   procedure Finish
   with Pre => Start <= Fill, Post => Start = Fill;

end Dis_Frames;
